//! A starter's files, renamed for a new app. A starter is a real crate with names of its
//! own (`haplak-starter-minimal`, `haplak_starter_minimal`, `Haplak Starter Minimal`), not
//! placeholders, so it compiles and is tested as it is; the creator replaces those names.

use crate::core::names::Names;

/// Where the new app finds `haplak`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Haplak {
    /// From crates.io, at this version (the creator's own).
    Version(String),
    /// A checkout of the framework: the `haplak` crate's directory.
    Path(String),
}

/// The names a starter's crate uses: `haplak-starter-minimal` and its other forms.
pub fn starter_names(starter: &str) -> Names {
    let title = starter
        .split(['-', '_'])
        .map(|w| w[..1].to_ascii_uppercase() + &w[1..])
        .collect::<Vec<_>>()
        .join(" ");
    Names {
        kebab: format!("haplak-starter-{starter}"),
        snake: format!("haplak_starter_{}", starter.replace('-', "_")),
        title: format!("Haplak Starter {title}"),
    }
}

/// A starter file's text with the starter's names replaced by the app's.
pub fn rename(text: &str, starter: &Names, app: &Names) -> String {
    text.replace(&starter.kebab, &app.kebab)
        .replace(&starter.snake, &app.snake)
        .replace(&starter.title, &app.title)
}

/// A starter's `Cargo.toml` with each `haplak` dependency (written `haplak = { path = "..",
/// ... }` in the starter) pointing where `haplak` says.
pub fn dependency(manifest: &str, haplak: &Haplak) -> String {
    let lines = manifest.lines().map(|line| {
        let Some(rest) = line.strip_prefix("haplak = { path = \"") else {
            return line.to_string();
        };
        let Some((_, after)) = rest.split_once('"') else {
            return line.to_string();
        };
        match haplak {
            Haplak::Version(v) => format!("haplak = {{ version = \"{v}\"{after}"),
            Haplak::Path(p) => format!("haplak = {{ path = {p:?}{after}"),
        }
    });
    lines.collect::<Vec<_>>().join("\n") + if manifest.ends_with('\n') { "\n" } else { "" }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> (Names, Names) {
        (starter_names("minimal"), Names::new("tea-shop").unwrap())
    }

    #[test]
    fn every_form_of_the_name_is_replaced() {
        let (starter, app) = names();
        let text = "name = \"haplak-starter-minimal\"\nhaplak_starter_minimal::app()\napp-name = Haplak Starter Minimal\nAPP=haplak-starter-minimal\n";
        assert_eq!(
            rename(text, &starter, &app),
            "name = \"tea-shop\"\ntea_shop::app()\napp-name = Tea Shop\nAPP=tea-shop\n"
        );
    }

    #[test]
    fn the_dependency_points_at_a_version_or_a_checkout() {
        let manifest = "[dependencies]\nhaplak = { path = \"../../../haplak\", default-features = false }\nserde = \"1\"\n\n[dev-dependencies]\nhaplak = { path = \"../../../haplak\", default-features = false, features = [\"testing\"] }\n";
        assert_eq!(
            dependency(manifest, &Haplak::Version("0.1.0".into())),
            "[dependencies]\nhaplak = { version = \"0.1.0\", default-features = false }\nserde = \"1\"\n\n[dev-dependencies]\nhaplak = { version = \"0.1.0\", default-features = false, features = [\"testing\"] }\n"
        );
        assert!(
            dependency(manifest, &Haplak::Path("/src/haplak".into()))
                .contains("haplak = { path = \"/src/haplak\", default-features = false }\n")
        );
    }
}
