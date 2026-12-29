//! Files only their owner may read: an export has everything the database does.

use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Creates `path`, or empties it: nobody else may read what is then written, even if they
/// could read the file that was there. (A device, `/dev/null` say, or a pipe is left as it is.)
pub(crate) fn file(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    if file.metadata()?.is_file() {
        file.set_permissions(Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// Creates the directory `path`, if it isn't there. (One that is may be shared, so it's left as
/// it is: the files in it are private all the same.)
pub(crate) fn directory(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Creates the directory `path`, or closes it to everyone else.
#[cfg(feature = "cli")]
pub(crate) fn own_directory(path: &Path) -> io::Result<()> {
    directory(path)?;
    std::fs::set_permissions(path, Permissions::from_mode(0o700))
}
