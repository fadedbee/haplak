//! What a node is called on its pages (their "Served by" footer): its peer's `name`, as the
//! status page and the logs call it, else its name in the cluster's DNS (`node0`).

/// Node `id`'s name: `peer_name` if it has one, else `dns_node_name` (the DNS config's
/// `node_name`, a label with `{id}` in it), else `node{id}`.
pub fn node_name(id: u16, peer_name: Option<&str>, dns_node_name: Option<&str>) -> String {
    match peer_name {
        Some(name) => name.to_string(),
        None => dns_node_name.unwrap_or("node{id}").replace("{id}", &id.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_is_called_by_its_name_else_its_dns_name() {
        assert_eq!(node_name(1, Some("ev"), Some("srv-{id}")), "ev");
        assert_eq!(node_name(1, None, Some("srv-{id}")), "srv-1");
        assert_eq!(node_name(0, None, None), "node0");
    }
}
