//! macOS asks separately for each protected place an app touches. Zenbu touches
//! none of them until Full Disk Access covers them all, so nobody meets a
//! row of surprise dialogs.

use crate::Config;
use std::path::Path;

/// Below the home folder; reading any of these can raise a dialog.
/// `Library` holds iCloud Drive and other apps' data.
const PROTECTED: [&str; 7] = ["Desktop", "Documents", "Downloads", "Movies", "Music", "Pictures", "Library"];

/// Would a scan with this configuration reach protected places?
pub fn needs_permission(config: &Config, home: &Path) -> bool {
    config.roots.iter().any(|r| {
        home.starts_with(r) || PROTECTED.iter().any(|p| r.starts_with(home.join(p))) || r.starts_with("/Volumes")
    })
}

/// The same configuration, minus everything that could raise a dialog.
pub fn without_protected(mut config: Config, home: &Path) -> Config {
    let mut places: Vec<_> = PROTECTED.iter().map(|p| home.join(p)).collect();
    places.push("/Volumes".into());
    config.roots.retain(|r| !places.iter().any(|p| r.starts_with(p)));
    config.exclude.extend(places.iter().map(|p| p.to_string_lossy().into_owned()));
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_places() {
        let home = Path::new("/Users/hana");
        let with = |roots: &[&str]| Config { roots: roots.iter().map(Into::into).collect(), ..Default::default() };
        assert!(needs_permission(&with(&["/"]), home));
        assert!(needs_permission(&with(&["/Users/hana/Documents/a"]), home));
        assert!(needs_permission(&with(&["/usr/share", "/Volumes/usb"]), home));
        assert!(!needs_permission(&with(&["/usr/share", "/Users/hana/src"]), home));

        let c = without_protected(with(&["/", "/Users/hana/Music"]), home);
        assert_eq!(c.roots, [Path::new("/")]);
        let ex = crate::scan::Excludes::new(&c.exclude);
        assert!(ex.covers(Path::new("/Users/hana/Music/Music/x"), Path::new("/")));
        assert!(!ex.covers(Path::new("/Users/hana/src/x"), Path::new("/")));
        assert!(!needs_permission(&with(&["/Users/hana/src"]), home));
    }
}
