//! `haplak deploy init`'s files, from a [`DeployConfig`], for one package: `deploy/production/`
//! for the app, or `deploy/staging/` for its `staging-` package. Each node's config
//! (through haplak-config, as the app's `cluster-config` writes a local cluster's), the
//! deploy script, and a README saying what each is for. The unit and install scripts are
//! in the package `haplak package` builds; the secrets are made by `deploy.rs`, around
//! this, since they're random.

use haplak_config::pure::cluster::{Layout, configs, deploy_layout};
use haplak_config::pure::config::DeployConfig;
use haplak_config::pure::route::{Form, RouteConfig};

/// One file, under the package's directory: its path there, its text, and whether it's a
/// script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub text: String,
    pub executable: bool,
}

const DEPLOY_SH: &str = include_str!("../../snippets/deploy/deploy.sh.txt");
const HOST_SH: &str = include_str!("../../snippets/deploy/host.sh.txt");
const README: &str = include_str!("../../snippets/deploy/README.md.txt");

const GITIGNORE: &str = "\
# The cluster's secrets: keep them out of the repository. (The directories are
# deploy.sh wipe's: the new secrets while it runs, and the old ones after.)
/secret
/node-secret
/wipe/
/before-wipe/
";

/// The secrets every node shares, in the package's directory, made by `deploy.rs`.
pub const SECRETS: [&str; 2] = ["secret", "node-secret"];

/// The package's directory under `deploy/`.
pub fn dir_name(staging: bool) -> &'static str {
    if staging { "staging" } else { "production" }
}

/// Every file `deploy init` writes for the app `app` (its binary's name), but the secrets.
/// `deploy.json` records the port block, chosen now if not given, so it never changes by
/// itself.
pub fn files(app: &str, deploy: &DeployConfig) -> Result<Vec<File>, String> {
    let package = deploy.package(app)?;
    let deploy = &DeployConfig { port_base: Some(deploy.port_base_for(&package)), ..deploy.clone() };
    let layout = deploy_layout(deploy, app)?;
    let file = |path: String, text: String, executable| File { path, text, executable };
    let mut files = vec![file("deploy.json".into(), json(&serde_json::to_value(deploy).map_err(|e| e.to_string())?), false)];
    let configs = configs(&layout);
    for (name, config) in &configs {
        // `n0.json` is node 0's: on its host, `/etc/haplak/<package>/config.json`.
        let dir = name.trim_end_matches(".json");
        files.push(file(format!("{dir}/config.json"), json(config), false));
    }
    // One line per host, which each names.
    let targets: Vec<String> = deploy.hosts.iter().map(|h| format!("    {} # {}", deploy.target_of(h.ip), h.ip)).collect();
    let hosts: Vec<String> = deploy.hosts.iter().map(|h| h.ip.to_string()).collect();
    // Quoted, since a node without a name has an empty one.
    let names: Vec<String> = deploy.hosts.iter().map(|h| format!("\"{}\"", h.name.as_deref().unwrap_or(""))).collect();
    let kind = dir_name(deploy.staging);
    let fill = |template: &str| {
        template
            .replace("{{app}}", app)
            .replace("{{package}}", &package)
            .replace("{{kind}}", kind)
            .replace("{{form}}", deploy.form.as_str())
            .replace("{{staging_flag}}", if deploy.staging { "--staging" } else { "" })
            .replace("{{ssh_user}}", deploy.ssh_user.as_deref().unwrap_or(""))
            .replace("{{hosts}}", &hosts.join(" "))
            .replace("{{names}}", &names.join(" "))
            .replace("{{targets}}", &targets.join("\n"))
            .replace("{{zone}}", &deploy.zone)
            .replace("{{port_base}}", &deploy.port_base_for(&package).to_string())
            .replace("{{claimed_ports}}", &deploy.ports.iter().map(|p| format!(", {p}")).collect::<String>())
    };
    files.push(file("deploy.sh".into(), fill(DEPLOY_SH), true));
    files.push(file("host.sh".into(), fill(HOST_SH), true));
    if deploy.form == Form::Direct {
        // A direct-form host runs this app alone, so its firewall has only its route.
        let route = RouteConfig::of_config(&configs[0].1)?;
        files.push(file("firewall.ufw".into(), haplak_config::pure::firewall::ruleset(&[route], 22), false));
    }
    files.push(file("README.md".into(), readme(&fill(README), &layout, deploy), false));
    files.push(file(".gitignore".into(), GITIGNORE.into(), false));
    Ok(files)
}

/// JSON as the files hold it: pretty, with a last newline.
fn json(value: &serde_json::Value) -> String {
    serde_json::to_string_pretty(value).expect("JSON") + "\n"
}

/// The README, with the records the zone's parent needs, and what differs by form and
/// certificates.
fn readme(template: &str, layout: &Layout, deploy: &DeployConfig) -> String {
    let mut records = Vec::new();
    for (place, host) in layout.places.iter().zip(&deploy.hosts) {
        let name = format!("node{}.{}.", place.id, deploy.zone);
        let kind = if host.ip.is_ipv6() { "AAAA" } else { "A" };
        records.push(format!("    {}.  NS    {name}", deploy.zone));
        records.push(format!("    {name}  {kind}  {}", host.ip));
    }
    let named: Vec<String> = layout.places.iter().filter_map(|p| p.name.as_ref().map(|n| format!("`{n}` is node {}", p.id))).collect();
    if !named.is_empty() {
        let text = format!(
            "The nodes' own names ({}) need no records here: the cluster's DNS answers for them, as `{}.{}` does.",
            named.join(", "),
            layout.places.iter().find_map(|p| p.name.as_deref()).expect("one is named"),
            deploy.zone
        );
        records.push(String::new());
        records.extend(wrap(&text, 73).lines().map(|l| format!("   {l}")));
    }
    let https = match deploy.acme.as_str() {
        "none" => "Without HTTPS (`--acme none`), the nodes serve plain HTTP only.".to_string(),
        "staging" => "Each node orders its own certificate from Let's Encrypt's ACME test server \
             (`--acme staging`), through the cluster's DNS. Browsers don't trust its \
             certificates: once a deployment works, run `haplak deploy init` again \
             without `--acme staging` (after deleting the files it says differ)."
            .to_string(),
        _ => "Each node orders its own certificate from Let's Encrypt, through the cluster's \
             DNS: nothing is needed on port 80, and no proxy."
            .to_string(),
    };
    let form = match deploy.form {
        Form::Mux => "These nodes run behind **haplak-mux**, which deploy.sh installs on each host \
             the first time. It owns ports 53, 80 and 443, and forwards each connection or \
             query to the Haplak app on the host that claims its name, so other apps (and \
             a `staging-` package) can share these hosts: give each its own `--port-base`. \
             The nodes listen only on loopback, but for their peer port."
            .to_string(),
        Form::Direct => "These nodes are in **direct form** (`--direct`): each binds ports 53, 80 and \
             443 itself, with nothing in between, and must have its host to itself. No \
             other Haplak app, `staging-` package or haplak-mux can be installed beside it \
             (each refuses). To share the hosts later, run `haplak deploy init` again \
             without `--direct` (after deleting the files it says differ), and deploy node by \
             node: the cluster keeps serving, but each host's ports change hands in its \
             turn."
            .to_string(),
    };
    template.replace("{{records}}", &records.join("\n")).replace("{{https}}", &wrap(&https, 76)).replace("{{form_text}}", &wrap(&form, 76))
}

/// `text`, its words filled into lines of at most `width` characters.
fn wrap(text: &str, width: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(line) if line.len() + 1 + word.len() <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    lines.join("\n")
}

/// The app's binary's name, from its `Cargo.toml`: its first `[[bin]]`'s, else its
/// package's.
pub fn app_name(cargo_toml: &str) -> Option<String> {
    let mut section = "";
    let (mut bin, mut package) = (None, None);
    for line in cargo_toml.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line;
            continue;
        }
        let Some(value) = line.strip_prefix("name").map(str::trim).and_then(|l| l.strip_prefix('=')) else { continue };
        let value = value.trim().trim_matches('"').to_string();
        match section {
            "[[bin]]" if bin.is_none() => bin = Some(value),
            "[package]" if package.is_none() => package = Some(value),
            _ => {}
        }
    }
    bin.or(package)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deploy() -> DeployConfig {
        DeployConfig {
            hosts: ["192.0.2.10", "198.51.100.20", "2001:db8::30"].map(|h| h.parse().unwrap()).into(),
            zone: "shop.example".into(),
            agree_tos: true,
            contact: vec!["mailto:ops@shop.example".into()],
            host_targets: vec![("198.51.100.20".into(), "aarch64-unknown-linux-musl".into())],
            ..DeployConfig::default()
        }
    }

    fn text<'a>(files: &'a [File], path: &str) -> &'a str {
        &files.iter().find(|f| f.path == path).unwrap_or_else(|| panic!("no {path}")).text
    }

    #[test]
    fn every_file_for_three_hosts() {
        let files = files("shop", &deploy()).unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["deploy.json", "n0/config.json", "n1/config.json", "n2/config.json", "deploy.sh", "host.sh", "README.md", ".gitignore"]);
        for f in &files {
            assert!(!f.text.contains("{{"), "{} has a placeholder left", f.path);
            assert_eq!(f.executable, f.path.ends_with(".sh"), "{}", f.path);
        }
        assert!(text(&files, "n1/config.json").contains("\"id\": 1"));
        let sh = text(&files, "deploy.sh");
        assert!(sh.contains("HOSTS=(192.0.2.10 198.51.100.20 2001:db8::30)"), "{sh}");
        assert!(sh.contains("TARGETS=(\n    x86_64-unknown-linux-musl # 192.0.2.10\n    aarch64-unknown-linux-musl # 198.51.100.20\n"), "{sh}");
        assert!(sh.contains("NAMES=(\"\" \"\" \"\")\n"), "{sh}");
        for script in [sh, text(&files, "host.sh")] {
            assert!((script.contains("\nPACKAGE=shop\n") || script.contains("\nP=shop\n")) && script.contains("\nFORM=mux\n"));
        }
        assert!(sh.contains("\nDOMAIN=shop.example\n"));
        // The port block, chosen once, is kept in deploy.json.
        let again: DeployConfig = serde_json::from_str(text(&files, "deploy.json")).unwrap();
        let base = haplak_config::pure::route::suggest_port_base("shop");
        assert_eq!(again, DeployConfig { port_base: Some(base), ..deploy() });
        assert!(text(&files, "n0/config.json").contains(&format!("\"127.0.0.1:{}\"", base + 1)));
    }

    #[test]
    fn named_nodes() {
        let hosts = ["192.0.2.10,ev", "198.51.100.20", "2001:db8::30,hk"].map(|h| h.parse().unwrap()).into();
        let named = files("shop", &DeployConfig { hosts, ..deploy() }).unwrap();
        let sh = text(&named, "deploy.sh");
        assert!(sh.contains("HOSTS=(192.0.2.10 198.51.100.20 2001:db8::30)\nNAMES=(\"ev\" \"\" \"hk\")\n"), "{sh}");
        assert!(sh.contains("    x86_64-unknown-linux-musl # 192.0.2.10\n"), "{sh}");
        assert!(text(&named, "deploy.json").contains("\"192.0.2.10,ev\",\n    \"198.51.100.20\",\n"));
        assert!(text(&named, "n1/config.json").contains("\"name\": \"hk\""), "every node knows every name");
        let readme = text(&named, "README.md");
        assert!(readme.contains("`ev` is node 0, `hk` is node 2") && readme.contains("`ev.shop.example`"), "{readme}");
        assert!(readme.contains("shop.example.  NS    node0.shop.example.\n    node0.shop.example.  A  192.0.2.10\n"), "{readme}");
        assert!(readme.lines().filter(|l| !l.starts_with('|')).all(|l| l.len() <= 78), "{readme}");
        assert!(!text(&files("shop", &deploy()).unwrap(), "README.md").contains("own names"), "nothing about names when there are none");
    }

    #[test]
    fn staging_is_another_package() {
        let files = files("shop", &DeployConfig { staging: true, zone: "staging-shop.example".into(), ..deploy() }).unwrap();
        let sh = text(&files, "deploy.sh");
        assert!(sh.contains("PACKAGE=staging-shop\n") && sh.contains("STAGING=--staging\n") && sh.contains("DIR=deploy/staging\n"), "{sh}");
        assert!(text(&files, "n0/config.json").contains("/etc/haplak/staging-shop/secret"));
    }

    #[test]
    fn direct_form_has_its_own_firewall() {
        let files = files("shop", &DeployConfig { form: Form::Direct, ..deploy() }).unwrap();
        let ufw = text(&files, "firewall.ufw");
        let base = haplak_config::pure::route::suggest_port_base("shop");
        assert!(ufw.contains("allow 22/tcp\nallow 53\nallow 80/tcp\nallow 443/tcp\n"), "{ufw}");
        for peer in ["192.0.2.10", "198.51.100.20", "2001:db8::30"] {
            for proto in ["tcp", "udp"] {
                let rule = format!("allow proto {proto} from {peer} to any port {base} comment haplak:shop\n");
                assert!(ufw.contains(&rule), "{rule} in {ufw}");
            }
        }
        assert!(text(&files, "README.md").contains("**direct form**"));
        assert!(text(&files, "n0/config.json").contains("\"[::]:443\""));
    }

    #[test]
    fn a_mail_server_claims_its_ports() {
        let mail = DeployConfig { ports: vec![25, 587, 993], ..deploy() };
        let made = files("mailcluster", &mail).unwrap();
        assert!(text(&made, "README.md").contains("Ports 53 (UDP and TCP), 80 and 443, 25, 587, 993 must"));
        let base = haplak_config::pure::route::suggest_port_base("mailcluster");
        assert!(text(&made, "n1/config.json").contains(&format!("\"25\": \"127.0.0.1:{}\"", base + 4)));
        assert_eq!(serde_json::from_str::<DeployConfig>(text(&made, "deploy.json")).unwrap().ports, [25, 587, 993], "kept for next time");
        let direct = files("mailcluster", &DeployConfig { form: Form::Direct, ..mail }).unwrap();
        assert!(text(&direct, "firewall.ufw").contains("allow proto tcp to any port 993 comment haplak:mailcluster\n"));
    }

    #[test]
    fn the_readme_has_the_delegation() {
        let files = files("shop", &deploy()).unwrap();
        let readme = text(&files, "README.md");
        assert!(readme.contains("shop.example.  NS    node0.shop.example."));
        assert!(readme.contains("node2.shop.example.  AAAA  2001:db8::30"));
        assert!(readme.contains("**haplak-mux**"));
        assert!(readme.lines().filter(|l| !l.starts_with('|')).all(|l| l.len() <= 78), "{readme}");
        assert!(!readme.contains("test server"), "browser-trusted certificates by default");
    }

    #[test]
    fn the_apps_name() {
        assert_eq!(app_name("[package]\nname = \"shop-ch20\"\n\n[lib]\nname = \"shop\"\n\n[[bin]]\nname = \"shop\"\n").as_deref(), Some("shop"));
        assert_eq!(app_name("[package]\nname = \"shop\"\nversion = \"0.1.0\"\n").as_deref(), Some("shop"));
        assert_eq!(app_name("[lib]\nname = \"x\"\n"), None);
    }
}
