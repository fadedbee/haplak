//! The plain HTTP routes, since a WebSocket can't set cookies:
//!
//! - `POST /login` checks the identifier and password and sets the session cookie (or, for
//!   a user with a second factor, a login waiting for a code, and sends them to
//!   `/login/code`); `POST /login/code` takes the code (with the `totp` feature);
//! - `POST /register` registers, and logs in;
//! - `POST /logout` clears the session cookie;
//! - `POST /account/username` changes the username;
//! - `POST /account/password` changes the password, ending every other session, and gives
//!   this one a new cookie;
//! - `POST /account/logout-everywhere` ends every session of the user, this one included;
//! - `POST /users/signups`, `/users/update` and `/users/register`: an admin opens or closes
//!   registration, acts on a user, or (if allowed) a user registers someone;
//! - `POST /join` registers through an invitation, and logs in;
//! - `POST /account/email` and `/account/email/remove` set or remove the address,
//!   `POST /confirm-email` confirms it, `POST /forgot` asks for a reset link, and
//!   `POST /reset` chooses a new password through one (or a link an admin made), and logs
//!   in;
//! - `POST /account/recovery` and `/account/recovery/remove` set or remove the recovery
//!   address, and `POST /account/links-seen` notes that the user has been told of the links
//!   made for them.
//!
//! Each checks the form's CSRF token, and is rate limited per client network (or user). A
//! failure redirects back to the form with `?problem=<code>`, which the page shows (only
//! reached without JavaScript, or by a stale form: the live forms check first).

use crate::admin::UserAction;
use crate::auth::{Auth, HasAuth, Login, Refused, Registration};
use crate::pure::models::User;
use crate::pure::paths;
use axum::Router;
use axum::extract::{Form, State};
use axum::http::{Extensions, HeaderMap};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::post;
use haplak_view::{Lang, Live, Network};
use serde::Deserialize;
use std::sync::Arc;

/// The routes, for an app's state `S`, rate limited by `live` (the app's, built with the
/// same secret as its `Auth`): give them to `live.router_with`.
pub fn router<S: HasAuth>(state: Arc<S>, live: &Live<S>) -> Router {
    let config = &state.auth().config;
    let router = Router::new()
        .route(paths::LOGIN, post(login::<S>).route_layer(live.rate_limit("auth-login", &config.login_rates)))
        .route(paths::REGISTER, post(register::<S>).route_layer(live.rate_limit("auth-register", &config.register_rates)))
        .route(paths::LOGOUT, post(logout::<S>))
        .route(paths::ACCOUNT_USERNAME, post(rename::<S>).route_layer(live.rate_limit("auth-username", &config.login_rates)))
        .route(paths::ACCOUNT_PASSWORD, post(change_password::<S>).route_layer(live.rate_limit("auth-password", &config.login_rates)))
        .route(paths::LOGOUT_EVERYWHERE, post(logout_everywhere::<S>).route_layer(live.rate_limit("auth-logout-everywhere", &config.login_rates)))
        .route(paths::USERS_SIGNUPS, post(set_signups::<S>).route_layer(live.rate_limit("auth-users", &config.login_rates)))
        .route(paths::USERS_UPDATE, post(update_user::<S>).route_layer(live.rate_limit("auth-users", &config.login_rates)))
        .route(paths::USERS_REGISTER, post(register_someone::<S>).route_layer(live.rate_limit("auth-register-someone", &config.login_rates)))
        .route(paths::JOIN, post(join::<S>).route_layer(live.rate_limit("auth-join", &config.register_rates)))
        .route(paths::ACCOUNT_EMAIL, post(set_email::<S>).route_layer(live.rate_limit("auth-email", &config.email_rates)))
        .route(paths::ACCOUNT_EMAIL_REMOVE, post(remove_email::<S>).route_layer(live.rate_limit("auth-email-remove", &config.login_rates)))
        .route(paths::ACCOUNT_RECOVERY, post(set_recovery::<S>).route_layer(live.rate_limit("auth-email", &config.email_rates)))
        .route(paths::ACCOUNT_RECOVERY_REMOVE, post(remove_recovery::<S>).route_layer(live.rate_limit("auth-email-remove", &config.login_rates)))
        .route(paths::LINKS_SEEN, post(links_seen::<S>).route_layer(live.rate_limit("auth-links-seen", &config.login_rates)))
        .route(paths::CONFIRM_EMAIL, post(confirm_email::<S>).route_layer(live.rate_limit("auth-confirm", &config.login_rates)))
        .route(paths::FORGOT, post(forgot::<S>).route_layer(live.rate_limit("auth-forgot", &config.email_rates)))
        .route(paths::RESET, post(reset::<S>).route_layer(live.rate_limit("auth-reset", &config.login_rates)));
    #[cfg(feature = "totp")]
    let router = router.route(paths::LOGIN_CODE, post(login_code::<S>).route_layer(live.rate_limit("auth-login", &config.login_rates)));
    router.with_state(state)
}

/// The `?problem=` code for a refusal.
fn problem(r: &Refused) -> &'static str {
    match r {
        Refused::Taken => "taken",
        Refused::Closed => "closed",
        Refused::Invalid(m) if m.key == "auth-not-yourself" => "self",
        Refused::Invalid(m) if m.key == "auth-email-invalid" => "email",
        Refused::Invalid(m) if m.key == "auth-identifier-needed" => "identifier",
        Refused::Invalid(m) if m.key == "auth-code-locked" => "code-locked",
        Refused::Invalid(m) if m.key == "auth-username-invalid" => "username",
        Refused::Invalid(m) if m.key == "auth-recovery-elsewhere" => "elsewhere",
        Refused::InUse => "in-use",
        Refused::Link(m) if m.key == "auth-email-changed" => "changed",
        Refused::Invalid(_) => "invalid",
        Refused::Wrong => "wrong",
        Refused::LockedOut => "locked",
        Refused::Busy => "busy",
        Refused::NotAllowed => "forbidden",
        Refused::Link(m) if m.key == "auth-invite-used" => "used",
        Refused::Link(_) => "link",
        Refused::Unavailable(_) => "unavailable",
    }
}

/// The language emails asked for by this request are written in, with email on.
fn mail_lang(auth: &Auth, headers: &HeaderMap) -> Option<Lang> {
    let i18n = auth.mail.as_ref()?;
    Some(haplak_view::request_lang(i18n, &auth.sessions.read(headers), headers, None))
}

/// The site's address, for links in the emails this request asks for, if it is known.
fn base_url(auth: &Auth, headers: &HeaderMap) -> Option<String> {
    auth.base_url(headers.get(axum::http::header::HOST).and_then(|h| h.to_str().ok()))
}

/// What a new user's confirmation email needs: without the site's address, none is sent.
fn confirming(auth: &Auth, headers: &HeaderMap) -> Option<(Lang, String)> {
    let lang = mail_lang(auth, headers)?;
    Some((lang, base_url(auth, headers)?))
}

/// The network a request came from.
fn network(ext: &Extensions) -> Option<Network> {
    haplak_view::client_addr(ext).map(|a| Network::of(a.ip()))
}

/// The user a request's session belongs to, if it is still good.
async fn acting(auth: &Auth, headers: &HeaderMap) -> Option<User> {
    auth.user(&auth.sessions.read(headers)).await
}

fn back(to: &str, problem: &str) -> Response {
    Redirect::to(&format!("{to}?problem={problem}")).into_response()
}

/// Logs a user in, or for one with a second factor, starts a login waiting for a code. Where
/// they are is a network they're known to use from now on.
async fn logged_in(auth: &Auth, headers: &HeaderMap, ext: &Extensions, user: &User, at: u64) -> Response {
    let session = auth.sessions.read(headers);
    auth.succeeded(network(ext), user.id);
    if auth.has_two_factor(user.id).await.unwrap_or(true) {
        return (auth.pending_cookie(&session, user), Redirect::to(&paths::login_code())).into_response();
    }
    (auth.cookie(&session, user, at), Redirect::to(&auth.config.home)).into_response()
}

#[derive(Deserialize)]
struct Credentials {
    #[serde(rename = "_csrf_token", default)]
    csrf: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
}

async fn login<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, ext: Extensions, Form(f): Form<Credentials>) -> Response {
    let auth = state.auth();
    if !auth.csrf_valid(&f.csrf) {
        return back(&paths::login(), "expired");
    }
    let client = haplak_view::client_addr(&ext).map(|a| a.ip());
    let session = auth.sessions.read(&headers);
    match auth.attempt_login(client, &f.username, &f.password).await {
        Ok(Login::Ok(user)) => (auth.cookie(&session, &user, auth.applied_slot()), Redirect::to(&auth.config.home)).into_response(),
        Ok(Login::NeedsCode(user)) => (auth.pending_cookie(&session, &user), Redirect::to(&paths::login_code())).into_response(),
        Ok(Login::Wrong) => back(&paths::login(), "wrong"),
        Ok(Login::LockedOut) => back(&paths::login(), "locked"),
        Ok(Login::Disabled) => back(&paths::login(), "disabled"),
        Ok(Login::CodeUnavailable) => back(&paths::login(), "code-unavailable"),
        Err(_) => back(&paths::login(), "unavailable"),
    }
}

#[cfg(feature = "totp")]
#[derive(Deserialize)]
struct CodeForm {
    #[serde(rename = "_csrf_token", default)]
    csrf: String,
    #[serde(default)]
    code: String,
}

#[cfg(feature = "totp")]
async fn login_code<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, ext: Extensions, Form(f): Form<CodeForm>) -> Response {
    let auth = state.auth();
    let session = auth.sessions.read(&headers);
    let Some(id) = auth.pending(&session) else { return back(&paths::login(), "expired") };
    if !auth.csrf_valid(&f.csrf) {
        return back(&paths::login_code(), "expired");
    }
    let client = haplak_view::client_addr(&ext).map(|a| a.ip());
    let lang = mail_lang(auth, &headers);
    match auth.check_code(client, id, &f.code, lang.as_ref()).await {
        Ok(c) => (auth.cookie(&session, &c.value, c.slot), Redirect::to(&auth.config.home)).into_response(),
        Err(r) => back(&paths::login_code(), problem(&r)),
    }
}

#[derive(Deserialize)]
struct RegistrationForm {
    #[serde(rename = "_csrf_token", default)]
    csrf: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    confirm: String,
}

impl RegistrationForm {
    fn registration(&self) -> Registration {
        Registration { username: self.username.clone(), email: self.email.clone(), display_name: self.display_name.clone(), password: self.password.clone(), confirm: self.confirm.clone() }
    }
}

async fn register<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, ext: Extensions, Form(f): Form<RegistrationForm>) -> Response {
    let auth = state.auth();
    if !auth.csrf_valid(&f.csrf) {
        return back(&paths::register(), "expired");
    }
    let mail = confirming(auth, &headers);
    match auth.register(&f.registration(), mail.as_ref().map(|(l, b)| (l, b.as_str()))).await {
        Ok(c) => logged_in(auth, &headers, &ext, &c.value, c.slot).await,
        Err(r) => back(&paths::register(), problem(&r)),
    }
}

#[derive(Deserialize)]
struct Logout {
    #[serde(rename = "_csrf_token", default)]
    csrf: String,
}

async fn logout<S: HasAuth>(State(state): State<Arc<S>>, Form(f): Form<Logout>) -> Response {
    let auth = state.auth();
    if !auth.csrf_valid(&f.csrf) {
        return Redirect::to("/").into_response();
    }
    (auth.sessions.clear(), Redirect::to("/")).into_response()
}

#[derive(Deserialize)]
struct Rename {
    #[serde(rename = "_csrf_token", default)]
    csrf: String,
    #[serde(default)]
    username: String,
}

async fn rename<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, Form(f): Form<Rename>) -> Response {
    let auth = state.auth();
    let Some(me) = auth.signed_in(&auth.sessions.read(&headers)) else { return Redirect::to(&paths::login()).into_response() };
    if !auth.csrf_valid(&f.csrf) {
        return back(&paths::account(), "expired");
    }
    match auth.rename(*me.key(), &f.username).await {
        Ok(_) => Redirect::to(&format!("{}?done=username", paths::account())).into_response(),
        Err(r) => back(&paths::account(), problem(&r)),
    }
}

#[derive(Deserialize)]
struct NewPassword {
    #[serde(rename = "_csrf_token", default)]
    csrf: String,
    #[serde(default)]
    current: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    confirm: String,
}

async fn change_password<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, ext: Extensions, Form(f): Form<NewPassword>) -> Response {
    let auth = state.auth();
    let session = auth.sessions.read(&headers);
    let Some(me) = auth.signed_in(&session) else { return Redirect::to(&paths::login()).into_response() };
    if !auth.csrf_valid(&f.csrf) {
        return back(&paths::account(), "expired");
    }
    let client = haplak_view::client_addr(&ext).map(|a| a.ip());
    match auth.change_password(client, *me.key(), &f.current, &f.password, &f.confirm).await {
        // Every other session has ended; this one goes on, with a new cookie.
        Ok(c) => (auth.cookie(&session, &c.value, c.slot), Redirect::to(&format!("{}?done=password", paths::account()))).into_response(),
        Err(r) => back(&paths::account(), problem(&r)),
    }
}

async fn logout_everywhere<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, Form(f): Form<Logout>) -> Response {
    let auth = state.auth();
    let session = auth.sessions.read(&headers);
    let Some(me) = auth.signed_in(&session) else { return Redirect::to("/").into_response() };
    if !auth.csrf_valid(&f.csrf) {
        return back(&paths::account(), "expired");
    }
    match auth.end_sessions(*me.key()).await {
        Ok(_) => (auth.sessions.clear(), Redirect::to("/")).into_response(),
        Err(_) => back(&paths::account(), "unavailable"),
    }
}

#[derive(Deserialize)]
struct Signups {
    #[serde(rename = "_csrf_token", default)]
    csrf: String,
    #[serde(default)]
    open: String,
}

/// The acting admin, unless they must set up a second factor first.
async fn acting_admin(auth: &Auth, headers: &HeaderMap) -> Result<User, Response> {
    let Some(by) = acting(auth, headers).await else { return Err(Redirect::to(&paths::login()).into_response()) };
    if auth.needs_two_factor(&by) {
        return Err(Redirect::to(&paths::two_factor()).into_response());
    }
    Ok(by)
}

async fn set_signups<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, Form(f): Form<Signups>) -> Response {
    let auth = state.auth();
    let by = match acting_admin(auth, &headers).await {
        Ok(by) => by,
        Err(r) => return r,
    };
    if !auth.csrf_valid(&f.csrf) {
        return back(&paths::users(), "expired");
    }
    let open = f.open == "true";
    match auth.set_signups(&by, open).await {
        Ok(_) => Redirect::to(&format!("{}?done={}", paths::users(), if open { "signups-opened" } else { "signups-closed" })).into_response(),
        Err(r) => back(&paths::users(), problem(&r)),
    }
}

#[derive(Deserialize)]
struct Update {
    #[serde(rename = "_csrf_token", default)]
    csrf: String,
    #[serde(default)]
    user: String,
    #[serde(default)]
    action: String,
}

async fn update_user<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, Form(f): Form<Update>) -> Response {
    let auth = state.auth();
    let by = match acting_admin(auth, &headers).await {
        Ok(by) => by,
        Err(r) => return r,
    };
    if !auth.csrf_valid(&f.csrf) {
        return back(&paths::users(), "expired");
    }
    let (Some(action), Ok(id)) = (UserAction::parse(&f.action), f.user.parse::<u64>()) else { return back(&paths::users(), "invalid") };
    // A new password is shown once, on the live page, never in a redirect.
    if action == UserAction::NewPassword {
        return back(&paths::users(), "invalid");
    }
    let lang = mail_lang(auth, &headers);
    match auth.update_user(&by, id, action, lang.as_ref()).await {
        Ok(_) => Redirect::to(&format!("{}?done=updated", paths::users())).into_response(),
        Err(r) => back(&paths::users(), problem(&r)),
    }
}

async fn register_someone<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, Form(f): Form<RegistrationForm>) -> Response {
    let auth = state.auth();
    let by = match acting(auth, &headers).await {
        Some(by) if !auth.needs_two_factor(&by) => by,
        Some(_) => return Redirect::to(&paths::two_factor()).into_response(),
        None => return Redirect::to(&paths::login()).into_response(),
    };
    if !auth.csrf_valid(&f.csrf) {
        return back(&paths::invite(), "expired");
    }
    let mail = confirming(auth, &headers);
    match auth.register_by(&by, &f.registration(), mail.as_ref().map(|(l, b)| (l, b.as_str()))).await {
        Ok(_) => Redirect::to(&format!("{}?done=registered", paths::invite())).into_response(),
        Err(r) => back(&paths::invite(), problem(&r)),
    }
}

#[derive(Deserialize)]
struct Joining {
    #[serde(rename = "_csrf_token", default)]
    csrf: String,
    #[serde(default)]
    token: String,
    #[serde(flatten)]
    registration: RegistrationFields,
}

/// The registration fields of a form that has others too.
#[derive(Deserialize)]
struct RegistrationFields {
    #[serde(default)]
    username: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    confirm: String,
}

async fn join<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, ext: Extensions, Form(f): Form<Joining>) -> Response {
    let auth = state.auth();
    let again = |problem: &str| Redirect::to(&format!("{}?token={}&problem={problem}", paths::join(), haplak_view::encode(&f.token))).into_response();
    if !auth.csrf_valid(&f.csrf) {
        return again("expired");
    }
    let r = &f.registration;
    let registration = Registration { username: r.username.clone(), email: r.email.clone(), display_name: r.display_name.clone(), password: r.password.clone(), confirm: r.confirm.clone() };
    let mail = confirming(auth, &headers);
    match auth.join(&f.token, &registration, mail.as_ref().map(|(l, b)| (l, b.as_str()))).await {
        Ok(c) => logged_in(auth, &headers, &ext, &c.value, c.slot).await,
        Err(r) => again(problem(&r)),
    }
}

/// Sets an address, or a recovery address, or removes one (then without `email`).
#[derive(Deserialize)]
struct EmailForm {
    #[serde(rename = "_csrf_token", default)]
    csrf: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    current: String,
}

async fn set_email<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, ext: Extensions, Form(f): Form<EmailForm>) -> Response {
    let auth = state.auth();
    let Some(me) = acting(auth, &headers).await else { return Redirect::to(&paths::login()).into_response() };
    if !auth.csrf_valid(&f.csrf) {
        return back(&paths::account(), "expired");
    }
    let Some(lang) = mail_lang(auth, &headers) else { return back(&paths::account(), "forbidden") };
    let Some(base) = base_url(auth, &headers) else { return back(&paths::account(), "no-links") };
    let client = haplak_view::client_addr(&ext).map(|a| a.ip());
    match auth.set_email(client, &me, &f.current, &f.email, &lang, &base).await {
        Ok(_) => Redirect::to(&format!("{}?done=email-sent", paths::account())).into_response(),
        Err(r) => back(&paths::account(), problem(&r)),
    }
}

async fn remove_email<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, ext: Extensions, Form(f): Form<EmailForm>) -> Response {
    let auth = state.auth();
    let Some(me) = acting(auth, &headers).await else { return Redirect::to(&paths::login()).into_response() };
    if !auth.csrf_valid(&f.csrf) {
        return back(&paths::account(), "expired");
    }
    let lang = mail_lang(auth, &headers);
    let client = haplak_view::client_addr(&ext).map(|a| a.ip());
    match auth.remove_email(client, &me, &f.current, lang.as_ref()).await {
        Ok(_) => Redirect::to(&format!("{}?done=email-removed", paths::account())).into_response(),
        Err(r) => back(&paths::account(), problem(&r)),
    }
}

async fn set_recovery<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, ext: Extensions, Form(f): Form<EmailForm>) -> Response {
    let auth = state.auth();
    let Some(me) = acting(auth, &headers).await else { return Redirect::to(&paths::login()).into_response() };
    if !auth.csrf_valid(&f.csrf) {
        return back(&paths::account(), "expired");
    }
    let Some(lang) = mail_lang(auth, &headers) else { return back(&paths::account(), "forbidden") };
    let Some(base) = base_url(auth, &headers) else { return back(&paths::account(), "no-links") };
    let client = haplak_view::client_addr(&ext).map(|a| a.ip());
    match auth.set_recovery(client, &me, &f.current, &f.email, &lang, &base).await {
        Ok(_) => Redirect::to(&format!("{}?done=email-sent", paths::account())).into_response(),
        Err(r) => back(&paths::account(), problem(&r)),
    }
}

async fn remove_recovery<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, ext: Extensions, Form(f): Form<EmailForm>) -> Response {
    let auth = state.auth();
    let Some(me) = acting(auth, &headers).await else { return Redirect::to(&paths::login()).into_response() };
    if !auth.csrf_valid(&f.csrf) {
        return back(&paths::account(), "expired");
    }
    let lang = mail_lang(auth, &headers);
    let client = haplak_view::client_addr(&ext).map(|a| a.ip());
    match auth.remove_recovery(client, &me, &f.current, lang.as_ref()).await {
        Ok(_) => Redirect::to(&format!("{}?done=recovery-removed", paths::account())).into_response(),
        Err(r) => back(&paths::account(), problem(&r)),
    }
}

/// The user has read that an admin made a link to their account: not shown again.
async fn links_seen<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, Form(f): Form<Logout>) -> Response {
    let auth = state.auth();
    let Some(me) = acting(auth, &headers).await else { return Redirect::to(&paths::login()).into_response() };
    if auth.csrf_valid(&f.csrf) {
        let _ = auth.saw_links(me.id).await; // shown again, if it couldn't be written
    }
    Redirect::to(&auth.config.home).into_response()
}

#[derive(Deserialize)]
struct TokenForm {
    #[serde(rename = "_csrf_token", default)]
    csrf: String,
    #[serde(default)]
    token: String,
}

/// Back to a link's page, keeping its token, with a problem.
fn back_with_token(to: &str, token: &str, problem: &str) -> Response {
    Redirect::to(&format!("{to}?token={}&problem={problem}", haplak_view::encode(token))).into_response()
}

async fn confirm_email<S: HasAuth>(State(state): State<Arc<S>>, Form(f): Form<TokenForm>) -> Response {
    let auth = state.auth();
    if !auth.csrf_valid(&f.csrf) {
        return back_with_token(&paths::confirm_email(), &f.token, "expired");
    }
    match auth.confirm_email(&f.token).await {
        Ok(_) => Redirect::to(&format!("{}?done=email-confirmed", paths::confirm_email())).into_response(),
        Err(r) => back_with_token(&paths::confirm_email(), &f.token, problem(&r)),
    }
}

#[derive(Deserialize)]
struct Forgot {
    #[serde(rename = "_csrf_token", default)]
    csrf: String,
    #[serde(default)]
    who: String,
}

async fn forgot<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, Form(f): Form<Forgot>) -> Response {
    let auth = state.auth();
    if !auth.csrf_valid(&f.csrf) {
        return back(&paths::forgot(), "expired");
    }
    let Some(lang) = mail_lang(auth, &headers) else { return back(&paths::forgot(), "forbidden") };
    let Some(base) = base_url(auth, &headers) else { return back(&paths::forgot(), "no-links") };
    match auth.forgot(&f.who, &lang, &base).await {
        // The same whether or not there is such an account.
        Ok(()) => Redirect::to(&format!("{}?done=sent", paths::forgot())).into_response(),
        Err(r) => back(&paths::forgot(), problem(&r)),
    }
}

#[derive(Deserialize)]
struct Reset {
    #[serde(rename = "_csrf_token", default)]
    csrf: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    confirm: String,
}

async fn reset<S: HasAuth>(State(state): State<Arc<S>>, headers: HeaderMap, ext: Extensions, Form(f): Form<Reset>) -> Response {
    let auth = state.auth();
    if !auth.csrf_valid(&f.csrf) {
        return back_with_token(&paths::reset(), &f.token, "expired");
    }
    match auth.reset_password(&f.token, &f.password, &f.confirm).await {
        // Every other session has ended; this one starts, with the new password (and, for a
        // user with a second factor, waits for a code: a reset never removes it).
        Ok(c) => logged_in(auth, &headers, &ext, &c.value, c.slot).await,
        Err(r) => back_with_token(&paths::reset(), &f.token, problem(&r)),
    }
}
