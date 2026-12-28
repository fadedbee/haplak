//! The socket unit that holds the public ports apps claim (a mail server's 25, 587 and
//! others): `haplak-mux-ports.socket`, written from the routes, so a host with no app
//! claiming a port doesn't listen on it. systemd passes its sockets to haplak-mux, as it
//! passes `haplak-mux.socket`'s, as both name `haplak-mux.service`.

/// The unit's name.
pub const UNIT: &str = "haplak-mux-ports.socket";

/// Where it's written: an administrator's unit, not a package's, as no package owns it.
pub const PATH: &str = "/etc/systemd/system/haplak-mux-ports.socket";

/// The unit for `ports`, or `None` if none is claimed (no unit at all).
pub fn socket_unit(ports: &[u16]) -> Option<String> {
    if ports.is_empty() {
        return None;
    }
    let listen: String = ports.iter().map(|p| format!("ListenStream={p}\n")).collect();
    Some(format!(
        "# The public ports Haplak apps here claim whole, held by systemd for haplak-mux,\n\
         # which forwards each to the app that claims it. Written by `haplak-mux ports\n\
         # --apply` (packages' install scripts run it) from /etc/haplak/*/route.json: do\n\
         # not edit.\n\
         [Unit]\n\
         Description=haplak-mux's sockets for the ports Haplak apps here claim\n\
         \n\
         [Socket]\n\
         {listen}\
         BindIPv6Only=both\n\
         NoDelay=true\n\
         Service=haplak-mux.service\n\
         \n\
         [Install]\n\
         WantedBy=sockets.target\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unit_for_the_claimed_ports() {
        assert_eq!(socket_unit(&[]), None, "none claimed, nothing listens");
        let unit = socket_unit(&[25, 587]).unwrap();
        assert!(unit.contains("[Socket]\nListenStream=25\nListenStream=587\nBindIPv6Only=both\n"), "{unit}");
        assert!(unit.contains("Service=haplak-mux.service\n"));
    }
}
