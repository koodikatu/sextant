//! Network addresses (`inet`, `cidr`, `macaddr`, `macaddr8`) and `uuid`, in PostgreSQL's text
//! form.

use std::fmt::{self, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

/// Why text is not a network address or UUID in PostgreSQL's text form.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not a {0} in PostgreSQL's text form")]
pub struct ParseNetError(&'static str);

/// An IP address with a netmask length: the content of an `inet` or a `cidr`.
///
/// An `inet` may have bits set to the right of the netmask (`192.168.0.1/24`, a host in its
/// network); a `cidr` may not. [`Value`](super::Value) tells them apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Inet {
    addr: IpAddr,
    bits: u8,
}

impl Inet {
    /// An address with a netmask length, if the length fits the address family (32 for IPv4,
    /// 128 for IPv6).
    pub fn new(addr: IpAddr, bits: u8) -> Option<Inet> {
        (bits <= max_bits(addr)).then_some(Inet { addr, bits })
    }

    /// The address.
    pub fn addr(self) -> IpAddr {
        self.addr
    }

    /// The netmask length.
    pub fn bits(self) -> u8 {
        self.bits
    }

    /// Writes the text form of an `inet` (`cidr: false`), which leaves out a full-length
    /// netmask (`10.0.0.1`), or of a `cidr`, which always shows it (`10.0.0.1/32`).
    pub fn write_text<W: Write>(self, out: &mut W, cidr: bool) -> fmt::Result {
        match self.addr {
            IpAddr::V4(addr) => write!(out, "{addr}")?,
            IpAddr::V6(addr) => write_ipv6(out, addr)?,
        }
        if cidr || self.bits != max_bits(self.addr) {
            write!(out, "/{}", self.bits)?;
        }
        Ok(())
    }

    /// Reads `address[/bits]`; without `/bits` the netmask is full length.
    pub fn parse(text: &str) -> Result<Inet, ParseNetError> {
        const WHAT: ParseNetError = ParseNetError("network address");
        let (addr, bits) = match text.split_once('/') {
            Some((addr, bits)) => (addr, Some(bits)),
            None => (text, None),
        };
        let addr: IpAddr = addr.parse().map_err(|_| WHAT)?;
        let bits = match bits {
            Some(bits) if !bits.is_empty() && bits.bytes().all(|b| b.is_ascii_digit()) => {
                bits.parse().map_err(|_| WHAT)?
            }
            Some(_) => return Err(WHAT),
            None => max_bits(addr),
        };
        Inet::new(addr, bits).ok_or(WHAT)
    }
}

fn max_bits(addr: IpAddr) -> u8 {
    match addr {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    }
}

/// An IPv6 address the way PostgreSQL prints it (BIND's `inet_ntop6`): the longest run of at
/// least two zero groups becomes `::`, and an address that starts with six zero groups, or five
/// and `ffff`, ends in dotted IPv4 notation.
fn write_ipv6<W: Write>(out: &mut W, addr: Ipv6Addr) -> fmt::Result {
    let words = addr.segments();
    // The longest run of zero groups; the first one wins a tie.
    let (mut best_start, mut best_len) = (0, 0);
    let mut run_start = None;
    for i in 0..=8 {
        match (words.get(i), run_start) {
            (Some(0), None) => run_start = Some(i),
            (Some(0), Some(_)) => {}
            (_, Some(start)) => {
                if i - start > best_len {
                    (best_start, best_len) = (start, i - start);
                }
                run_start = None;
            }
            (_, None) => {}
        }
    }
    let compress = best_len >= 2;
    let mut i = 0;
    while i < 8 {
        if compress && i == best_start {
            out.write_char(':')?;
            i += best_len;
            if i == 8 {
                out.write_char(':')?;
            }
            continue;
        }
        if i != 0 {
            out.write_char(':')?;
        }
        let embedded_ipv4 = i == 6
            && compress
            && best_start == 0
            && (best_len == 6 || (best_len == 5 && words[5] == 0xffff));
        if embedded_ipv4 {
            let [.., a, b, c, d] = addr.octets();
            return write!(out, "{}", Ipv4Addr::new(a, b, c, d));
        }
        write!(out, "{:x}", words[i])?;
        i += 1;
    }
    Ok(())
}

/// A `macaddr`: six bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MacAddr(pub [u8; 6]);

/// A `macaddr8`: eight bytes (EUI-64).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MacAddr8(pub [u8; 8]);

fn write_hex_bytes<W: Write>(out: &mut W, bytes: &[u8], separator: Option<char>) -> fmt::Result {
    for (i, byte) in bytes.iter().enumerate() {
        if i != 0
            && let Some(separator) = separator
        {
            out.write_char(separator)?;
        }
        write!(out, "{byte:02x}")?;
    }
    Ok(())
}

/// Reads `N` bytes as hex pairs separated by `:` or `-`.
fn parse_mac<const N: usize>(text: &str) -> Option<[u8; N]> {
    let separator = if text.contains('-') { '-' } else { ':' };
    let mut bytes = [0; N];
    let mut parts = text.split(separator);
    for byte in &mut bytes {
        let part = parts.next()?;
        if part.len() != 2 {
            return None;
        }
        *byte = u8::from_str_radix(part, 16).ok()?;
    }
    parts.next().is_none().then_some(bytes)
}

impl fmt::Display for MacAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_hex_bytes(f, &self.0, Some(':'))
    }
}

impl FromStr for MacAddr {
    type Err = ParseNetError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        parse_mac(text)
            .map(MacAddr)
            .ok_or(ParseNetError("MAC address"))
    }
}

impl fmt::Display for MacAddr8 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_hex_bytes(f, &self.0, Some(':'))
    }
}

impl FromStr for MacAddr8 {
    type Err = ParseNetError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        parse_mac(text)
            .map(MacAddr8)
            .ok_or(ParseNetError("MAC address"))
    }
}

/// A `uuid`: sixteen bytes, printed in lowercase with hyphens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Uuid(pub [u8; 16]);

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = &self.0;
        write_hex_bytes(f, &b[..4], None)?;
        f.write_char('-')?;
        write_hex_bytes(f, &b[4..6], None)?;
        f.write_char('-')?;
        write_hex_bytes(f, &b[6..8], None)?;
        f.write_char('-')?;
        write_hex_bytes(f, &b[8..10], None)?;
        f.write_char('-')?;
        write_hex_bytes(f, &b[10..], None)
    }
}

/// Reads the hyphenated form in either case, with or without braces, or 32 hex digits.
impl FromStr for Uuid {
    type Err = ParseNetError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        const WHAT: ParseNetError = ParseNetError("UUID");
        let text = text
            .strip_prefix('{')
            .and_then(|t| t.strip_suffix('}'))
            .unwrap_or(text);
        let hyphenated = text.len() == 36
            && text
                .char_indices()
                .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) == (c == '-'));
        if !hyphenated && text.len() != 32 {
            return Err(WHAT);
        }
        let digits: Vec<u8> = text.bytes().filter(|&b| b != b'-').collect();
        if digits.len() != 32 {
            return Err(WHAT);
        }
        let mut bytes = [0; 16];
        for (byte, pair) in bytes.iter_mut().zip(digits.chunks(2)) {
            let pair = std::str::from_utf8(pair).map_err(|_| WHAT)?;
            *byte = u8::from_str_radix(pair, 16).map_err(|_| WHAT)?;
        }
        Ok(Uuid(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn inet_text(text: &str, cidr: bool) -> String {
        let mut out = String::new();
        Inet::parse(text)
            .unwrap()
            .write_text(&mut out, cidr)
            .unwrap();
        out
    }

    #[test]
    fn inet_and_cidr_print_like_postgres() {
        assert_eq!(inet_text("192.168.0.1", false), "192.168.0.1");
        assert_eq!(inet_text("192.168.0.1/24", false), "192.168.0.1/24");
        assert_eq!(inet_text("192.168.0.0/24", true), "192.168.0.0/24");
        assert_eq!(inet_text("10.0.0.1", true), "10.0.0.1/32");
        assert_eq!(inet_text("::1", false), "::1");
        assert_eq!(inet_text("::", false), "::");
        assert_eq!(inet_text("::/0", true), "::/0");
        assert_eq!(inet_text("2001:db8::/32", true), "2001:db8::/32");
        assert_eq!(
            inet_text("2001:db8:0:0:1:0:0:1", false),
            "2001:db8::1:0:0:1"
        );
        assert_eq!(inet_text("2001:0:0:1:0:0:0:1", false), "2001:0:0:1::1");
        assert_eq!(inet_text("1:0:2:3:4:5:6:7", false), "1:0:2:3:4:5:6:7");
        assert_eq!(inet_text("1:2:3:4:5:6:7:0", false), "1:2:3:4:5:6:7:0");
        assert_eq!(inet_text("1:2:3:4:5:6::", false), "1:2:3:4:5:6::");
        assert_eq!(inet_text("::ffff:1.2.3.4", false), "::ffff:1.2.3.4");
        assert_eq!(inet_text("::1.2.3.4", false), "::1.2.3.4");
        assert_eq!(inet_text("::ffff:0:1.2.3.4", false), "::ffff:0:102:304");
        assert_eq!(inet_text("fe80::1/64", false), "fe80::1/64");
        let inet = Inet::parse("10.1.2.3/8").unwrap();
        assert_eq!((inet.addr(), inet.bits()), ("10.1.2.3".parse().unwrap(), 8));
    }

    #[test]
    fn rejects_bad_addresses() {
        for bad in [
            "",
            "10.0.0.1/33",
            "::1/129",
            "10.0.0.1/",
            "10.0.0.1/x",
            "10.0.0",
            "x",
        ] {
            assert!(Inet::parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(Inet::new(Ipv4Addr::LOCALHOST.into(), 33), None);
    }

    #[test]
    fn mac_addresses_print_like_postgres() {
        let mac: MacAddr = "08:00:2B:01:02:03".parse().unwrap();
        assert_eq!(mac.to_string(), "08:00:2b:01:02:03");
        assert_eq!("08-00-2b-01-02-03".parse(), Ok(mac));
        let mac8: MacAddr8 = "08:00:2b:01:02:03:04:05".parse().unwrap();
        assert_eq!(mac8.to_string(), "08:00:2b:01:02:03:04:05");
        for bad in [
            "08:00:2b:01:02",
            "08:00:2b:01:02:03:04",
            "08:00:2b:01:02:zz",
            "0800.2b01.0203",
        ] {
            assert!(bad.parse::<MacAddr>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn uuids_print_in_lowercase_with_hyphens() {
        let text = "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11";
        let uuid: Uuid = text.parse().unwrap();
        assert_eq!(uuid.to_string(), text);
        assert_eq!("A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11".parse(), Ok(uuid));
        assert_eq!("{a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11}".parse(), Ok(uuid));
        assert_eq!("a0eebc999c0b4ef8bb6d6bb9bd380a11".parse(), Ok(uuid));
        for bad in [
            "",
            "a0eebc99-9c0b4-ef8-bb6d-6bb9bd380a11",
            "a0eebc999c0b4ef8bb6d6bb9bd380a1g",
        ] {
            assert!(bad.parse::<Uuid>().is_err(), "{bad:?}");
        }
    }

    proptest! {
        #[test]
        fn addresses_round_trip(v6: bool, bytes: [u8; 16], bits: u8, cidr: bool) {
            let addr: IpAddr = if v6 {
                Ipv6Addr::from(bytes).into()
            } else {
                Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]).into()
            };
            let inet = Inet::new(addr, bits % (max_bits(addr) + 1)).unwrap();
            let mut text = String::new();
            inet.write_text(&mut text, cidr).unwrap();
            prop_assert_eq!(Inet::parse(&text), Ok(inet));
        }

        #[test]
        fn macs_and_uuids_round_trip(bytes: [u8; 16]) {
            let mac = MacAddr(bytes[..6].try_into().unwrap());
            prop_assert_eq!(mac.to_string().parse(), Ok(mac));
            let mac8 = MacAddr8(bytes[..8].try_into().unwrap());
            prop_assert_eq!(mac8.to_string().parse(), Ok(mac8));
            prop_assert_eq!(Uuid(bytes).to_string().parse(), Ok(Uuid(bytes)));
        }
    }
}
