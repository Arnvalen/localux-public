//! Adresses réseau de cette machine, à inscrire dans le certificat du serveur.
//!
//! Le Pi change d'adresse quand on le déplace ou quand le DHCP en décide autrement, et il peut
//! avoir une adresse Ethernet et une adresse Wi-Fi en même temps. Seules les adresses IPv4
//! privées sont retenues : ce sont celles que la CA locale accepte de certifier.

use std::net::{IpAddr, Ipv4Addr};

/// Plafond d'adresses ajoutées automatiquement (ponts virtuels, conteneurs…).
const MAX_AUTO_ADDRESSES: usize = 8;

/// Noms configurés, puis (si `auto_ips`) les adresses IPv4 privées des interfaces actives.
pub fn certificate_names(configured: &[String], auto_ips: bool) -> Vec<String> {
    let mut names = configured.to_vec();
    if auto_ips {
        names.extend(local_private_ipv4());
    }
    names
}

fn local_private_ipv4() -> Vec<String> {
    match if_addrs::get_if_addrs() {
        Ok(interfaces) => select_private_ipv4(
            interfaces
                .iter()
                .filter(|interface| interface.is_oper_up())
                .map(if_addrs::Interface::ip),
        ),
        Err(error) => {
            tracing::warn!(%error, "interfaces réseau illisibles : adresses automatiques ignorées");
            Vec::new()
        }
    }
}

/// Garde les adresses IPv4 privées (RFC 1918), triées et sans doublon.
fn select_private_ipv4(addresses: impl IntoIterator<Item = IpAddr>) -> Vec<String> {
    let mut ips: Vec<Ipv4Addr> = addresses
        .into_iter()
        .filter_map(|ip| match ip {
            IpAddr::V4(v4) if v4.is_private() => Some(v4),
            _ => None,
        })
        .collect();
    ips.sort();
    ips.dedup();
    ips.truncate(MAX_AUTO_ADDRESSES);
    ips.into_iter().map(|ip| ip.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ips(list: &[&str]) -> Vec<IpAddr> {
        list.iter().map(|s| s.parse().unwrap()).collect()
    }

    #[test]
    fn only_private_ipv4_addresses_are_kept() {
        let kept = select_private_ipv4(ips(&[
            "127.0.0.1",
            "192.168.1.10",
            "10.0.0.7",
            "172.16.4.2",
            "8.8.8.8",
            "172.32.0.1",
            "169.254.3.4",
            "::1",
            "fd12::1",
            "2a02:1210::1",
        ]));
        assert_eq!(kept, vec!["10.0.0.7", "172.16.4.2", "192.168.1.10"]);
    }

    #[test]
    fn addresses_are_sorted_deduplicated_and_capped() {
        let kept = select_private_ipv4(ips(&["192.168.1.9", "192.168.1.2", "192.168.1.9"]));
        assert_eq!(kept, vec!["192.168.1.2", "192.168.1.9"]);

        let many: Vec<IpAddr> = (1..=20)
            .map(|n| IpAddr::V4(Ipv4Addr::new(10, 0, 0, n)))
            .collect();
        assert_eq!(select_private_ipv4(many).len(), MAX_AUTO_ADDRESSES);
    }

    #[test]
    fn automatic_addresses_follow_the_configured_names_and_can_be_disabled() {
        let configured = vec!["localux.local".to_string()];
        assert_eq!(certificate_names(&configured, false), configured);
        let with_auto = certificate_names(&configured, true);
        assert_eq!(with_auto[0], "localux.local");
        for extra in &with_auto[1..] {
            let ip: Ipv4Addr = extra.parse().expect("une adresse IPv4");
            assert!(ip.is_private(), "{ip} doit être privée");
        }
    }
}
