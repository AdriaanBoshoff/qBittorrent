//! The network adapters of the computer that Teal runs on, such as Ethernet, Wi-Fi or a VPN.

use std::{collections::BTreeMap, net::IpAddr};

/// The names the system shows, each with its addresses. Those without an address are not
/// connected, so they are left out.
#[cfg(feature = "engine")]
pub fn all() -> BTreeMap<String, Vec<IpAddr>> {
    use network_interface::{NetworkInterface, NetworkInterfaceConfig};
    let mut out: BTreeMap<String, Vec<IpAddr>> = BTreeMap::new();
    for adapter in NetworkInterface::show().unwrap_or_default() {
        let addresses = adapter.addr.iter().map(|a| a.ip()).filter(|ip| match ip {
            IpAddr::V4(ip) => !ip.is_link_local(),
            IpAddr::V6(ip) => !ip.is_unicast_link_local(),
        });
        let addresses: Vec<_> = addresses.collect();
        if !addresses.is_empty() {
            out.entry(adapter.name).or_default().extend(addresses);
        }
    }
    out
}

/// Teal sent these to the browser.
#[cfg(not(feature = "engine"))]
pub fn all() -> BTreeMap<String, Vec<IpAddr>> {
    crate::engine::adapters()
}

/// The address to use on an adapter. IPv4 when it has both, because IPv6 ones change often.
pub fn address(name: &str) -> Option<IpAddr> {
    let addresses = all().remove(name)?;
    addresses.into_iter().min_by_key(|ip| (ip.is_ipv6(), *ip))
}
