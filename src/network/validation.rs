pub use runwaymp_protocol::validation::*;

pub fn validate_endpoint(address: &str, port: u16) -> Result<(), String> {
    if port == 0 {
        return Err("Port must be between 1 and 65535.".into());
    }
    if address == "localhost" || address.parse::<std::net::Ipv4Addr>().is_ok() {
        Ok(())
    } else {
        Err("Enter an IPv4 address (for example 192.168.1.20), or localhost.".into())
    }
}
#[cfg(test)]
#[path = "../../tests/unit/network/validation.rs"]
mod tests;
