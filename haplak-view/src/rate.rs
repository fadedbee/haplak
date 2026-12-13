//! Rate limiting for live views and plain HTTP routes (the rules are
//! [`crate::core::rate`]'s):
//!
//! ```ignore
//! // Every event in these views: one line, nothing in the views.
//! let staff = LiveSession::new("staff").rate_limit(&[Rate::per_second(10)]);
//! // A costly action, in its handle_event (several rates must all allow it):
//! if ctx.rate_limited("email", &[Rate::per_hour(2), Rate::per_day(10)]) {
//!     return;
//! }
//! // Plain HTTP routes, from the app's `Live` (which knows who is logged in):
//! let limit = live.rate_limit("http", &[Rate::per_minute(60)]);
//! let http = Router::new().route(...).route_layer(limit);
//! ```
//!
//! Over a limit, an event is dropped and the view shows an error flash
//! ("Too many requests: try again in 12 seconds", in the viewer's
//! language); an HTTP request is answered `429` with `Retry-After`, and
//! the error page.

use crate::core::rate::{Rate, RateLimiter, Who};
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use haplak_message::Message;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

/// Every limit's counts on this node, shared by its views and routes.
#[derive(Debug)]
pub struct Limits {
    limiter: Mutex<RateLimiter>,
    origin: Instant,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { limiter: Mutex::default(), origin: Instant::now() }
    }
}

impl Limits {
    /// Counts a request against limit `name` for `who`, if every one of
    /// `rates` allows it; otherwise how long until all would.
    pub fn check(&self, name: &str, who: &Who, rates: &[Rate]) -> Result<(), Duration> {
        let now = self.origin.elapsed().as_millis() as u64;
        self.limiter.lock().expect("limits lock").check(name, who, rates, now).map_err(Duration::from_millis)
    }

    /// How many (limit, who) pairs are tracked.
    pub fn len(&self) -> usize {
        self.limiter.lock().expect("limits lock").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// What a refused event tells the viewer: "Too many requests: try again in
/// 12 seconds."
pub fn refusal(wait: Duration) -> Message {
    Message::new("view-rate-limited").arg("secs", wait.as_millis().div_ceil(1000).max(1) as i64)
}

/// Who a plain HTTP request is from, by its headers (the session's user).
pub(crate) type UserOf = Arc<dyn Fn(&HeaderMap) -> Option<String> + Send + Sync>;

/// A limit on plain HTTP routes (`Router::route_layer`), from
/// [`Live::rate_limit`](crate::Live::rate_limit): `429 Too Many Requests`,
/// with `Retry-After`, over it.
#[derive(Clone)]
pub struct RateLimit {
    pub(crate) name: Arc<str>,
    pub(crate) rates: Arc<[Rate]>,
    pub(crate) limits: Arc<Limits>,
    pub(crate) user: UserOf,
}

impl<S> tower_layer::Layer<S> for RateLimit {
    type Service = RateLimited<S>;

    fn layer(&self, inner: S) -> RateLimited<S> {
        RateLimited { limit: self.clone(), inner }
    }
}

/// A route behind a [`RateLimit`].
#[derive(Clone)]
pub struct RateLimited<S> {
    limit: RateLimit,
    inner: S,
}

impl<S> tower_service::Service<Request> for RateLimited<S>
where
    S: tower_service::Service<Request, Response = Response> + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), S::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request) -> Self::Future {
        let client = crate::server::client_addr(req.extensions()).map(|a| a.ip());
        let who = Who::of((self.limit.user)(req.headers()), client);
        match self.limit.limits.check(&self.limit.name, &who, &self.limit.rates) {
            Ok(()) => Box::pin(self.inner.call(req)),
            Err(wait) => {
                let secs = wait.as_millis().div_ceil(1000).max(1).to_string();
                // Bodiless: the error page says why, in the visitor's language.
                let mut r = StatusCode::TOO_MANY_REQUESTS.into_response();
                r.headers_mut().insert("retry-after", HeaderValue::from_str(&secs).expect("digits"));
                Box::pin(async move { Ok(r) })
            }
        }
    }
}
