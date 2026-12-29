//! Closing the pages a user already has open when they lose their access: `on_mount` checks a
//! page only as it mounts, so without this one left open would go on as before.

use crate::auth::{USER_KEY, accepts};
use crate::pure::models::User;
use haplak_db::{Database, Error, Event};
use haplak_view::{OpenPages, Session};
use std::sync::Arc;

/// Watches the users on this node, for as long as its database is open, and closes the pages of
/// each whose access goes (see [`closes`]). Every node applies every change, so each closes its
/// own.
pub(crate) fn follow(db: &Arc<Database>, pages: OpenPages) -> Result<(), Error> {
    let mut watch = db.watch::<User>(..)?;
    // Not kept open by this.
    let db = Arc::downgrade(db);
    tokio::spawn(async move {
        while let Some(event) = watch.next().await {
            match event {
                Ok(Event::Inserted { .. }) => {}
                Ok(Event::Updated { old, new, .. }) => {
                    pages.close_where(|s| closes(&old, Some(&new), s));
                }
                Ok(Event::Deleted { old, .. }) => {
                    pages.close_where(|s| closes(&old, None, s));
                }
                // This node was far behind, and missed changes: it can't tell whose, so every
                // logged-in page is checked again, by mounting again.
                Ok(Event::Lagged) => {
                    let Some(db) = db.upgrade() else { return };
                    let Ok(again) = db.watch::<User>(..) else { return };
                    watch = again;
                    pages.close_where(|s| s.contains_key(USER_KEY));
                }
                // Nor can it tell from a change it can't read.
                Err(_) => {
                    pages.close_where(|s| s.contains_key(USER_KEY));
                }
            }
        }
    });
    Ok(())
}

/// Whether the change of a user from `old` to `new` (`None`: removed) closes a page opened with
/// `session`: it's theirs, and the session has ended (logged out everywhere, a new password,
/// disabled), or they've stopped being an admin. The last leaves their session good, so their
/// ordinary pages come straight back.
fn closes(old: &User, new: Option<&User>, session: &Session) -> bool {
    if session.get(USER_KEY).is_none_or(|id| *id != old.id.to_string()) {
        return false;
    }
    new.is_none_or(|new| !accepts(new, session) || (old.admin && !new.admin))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{GEN_KEY, REGISTERED_KEY};
    use haplak_db::ClusterTime;

    fn session(id: u64, generation: u64) -> Session {
        [(USER_KEY, id), (REGISTERED_KEY, 1000), (GEN_KEY, generation)].into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn only_losing_access_closes_a_user_s_pages() {
        let ann = User { id: 7, ..User::new(Some("ann"), "Ann", String::new(), ClusterTime::from_unix_ms(1000)) };
        let admin = User { admin: true, ..ann.clone() };
        let ended = User { session_generation: 1, ..ann.clone() };
        let disabled = User { disabled: true, ..ann.clone() };
        let renamed = User { username: Some("anna".into()), ..ann.clone() };
        let mine = session(7, 0);
        for (old, new, closed) in [
            (&ann, Some(&ended), true),
            (&ann, Some(&disabled), true),
            (&admin, Some(&ann), true),
            (&ann, None, true),
            (&ann, Some(&renamed), false),
            (&ann, Some(&admin), false),
            (&disabled, Some(&ann), false),
        ] {
            assert_eq!(closes(old, new, &mine), closed, "{old:?} to {new:?}");
            assert!(!closes(old, new, &session(8, 0)), "someone else's");
            assert!(!closes(old, new, &Session::new()), "nobody's");
        }
        // The session that changed the password carries the new generation already.
        assert!(!closes(&ann, Some(&ended), &session(7, 1)));
    }
}
