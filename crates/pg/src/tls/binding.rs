//! SCRAM channel binding of type `tls-server-end-point` (RFC 5929, section 4.1): a hash of the
//! server's certificate, which binds a SCRAM-SHA-256-PLUS login to the TLS session it runs on.
//!
//! The hash function follows the certificate's signature algorithm: MD5 and SHA-1 are replaced
//! by SHA-256, any other hash is used as it is. Signature algorithms without a separate hash
//! (Ed25519, Ed448) and hashes PostgreSQL servers can't use here have no binding: the session is
//! then authenticated without channel binding, unless `channel_binding=require` forbids that.
//!
//! The hash is computed here rather than by the TLS crypto provider, so channel binding does not
//! depend on which provider sets up TLS, and SHA-512 is available, which no TLS cipher suite
//! uses.

use sha2::{Digest, Sha224, Sha256, Sha384, Sha512};

/// The hash of the channel binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndPointHash {
    Sha224,
    Sha256,
    Sha384,
    Sha512,
}

impl EndPointHash {
    fn digest(self, data: &[u8]) -> Vec<u8> {
        match self {
            Self::Sha224 => Sha224::digest(data).to_vec(),
            Self::Sha256 => Sha256::digest(data).to_vec(),
            Self::Sha384 => Sha384::digest(data).to_vec(),
            Self::Sha512 => Sha512::digest(data).to_vec(),
        }
    }
}

/// The `tls-server-end-point` channel binding for a server certificate (DER). `None` when the
/// certificate can't be read or its signature algorithm defines no hash for it.
pub(crate) fn tls_server_end_point(certificate: &[u8]) -> Option<Vec<u8>> {
    end_point_hash(certificate).map(|hash| hash.digest(certificate))
}

/// The hash for the channel binding of `certificate`, chosen from its signature algorithm.
pub(crate) fn end_point_hash(certificate: &[u8]) -> Option<EndPointHash> {
    // Certificate ::= SEQUENCE { tbsCertificate, signatureAlgorithm, signatureValue }
    let mut certificate = Der(Der(certificate).expect(SEQUENCE)?);
    certificate.expect(SEQUENCE)?;
    // AlgorithmIdentifier ::= SEQUENCE { algorithm OBJECT IDENTIFIER, parameters ANY OPTIONAL }
    let mut algorithm = Der(certificate.expect(SEQUENCE)?);
    let oid = algorithm.expect(OBJECT_IDENTIFIER)?;
    match oid {
        oid::RSASSA_PSS => pss_hash(algorithm.0),
        _ => signature_hash(oid),
    }
}

/// The hash of a signature algorithm that names its hash in its identifier.
fn signature_hash(oid: &[u8]) -> Option<EndPointHash> {
    use EndPointHash::{Sha224, Sha256, Sha384, Sha512};
    Some(match oid {
        oid::MD5_WITH_RSA
        | oid::SHA1_WITH_RSA
        | oid::ECDSA_WITH_SHA1
        | oid::DSA_WITH_SHA1
        | oid::SHA256_WITH_RSA
        | oid::ECDSA_WITH_SHA256
        | oid::DSA_WITH_SHA256 => Sha256,
        oid::SHA224_WITH_RSA | oid::ECDSA_WITH_SHA224 | oid::DSA_WITH_SHA224 => Sha224,
        oid::SHA384_WITH_RSA | oid::ECDSA_WITH_SHA384 | oid::DSA_WITH_SHA384 => Sha384,
        oid::SHA512_WITH_RSA | oid::ECDSA_WITH_SHA512 | oid::DSA_WITH_SHA512 => Sha512,
        _ => return None,
    })
}

/// The hash of an RSASSA-PSS signature, from its parameters (RFC 4055):
///
/// ```text
/// RSASSA-PSS-params ::= SEQUENCE {
///     hashAlgorithm    [0] HashAlgorithm DEFAULT sha1,
///     maskGenAlgorithm [1] ..., saltLength [2] ..., trailerField [3] ... }
/// ```
fn pss_hash(parameters: &[u8]) -> Option<EndPointHash> {
    let mut fields = Der(Der(parameters).expect(SEQUENCE)?);
    if fields.0.first() != Some(&HASH_ALGORITHM) {
        // The default hash, SHA-1, which the channel binding replaces with SHA-256.
        return Some(EndPointHash::Sha256);
    }
    let hash_algorithm = Der(fields.expect(HASH_ALGORITHM)?).expect(SEQUENCE)?;
    match Der(hash_algorithm).expect(OBJECT_IDENTIFIER)? {
        oid::MD5 | oid::SHA1 | oid::SHA256 => Some(EndPointHash::Sha256),
        oid::SHA224 => Some(EndPointHash::Sha224),
        oid::SHA384 => Some(EndPointHash::Sha384),
        oid::SHA512 => Some(EndPointHash::Sha512),
        _ => None,
    }
}

const SEQUENCE: u8 = 0x30;
const OBJECT_IDENTIFIER: u8 = 0x06;
/// `[0]`, constructed: the hash in RSASSA-PSS parameters.
const HASH_ALGORITHM: u8 = 0xa0;

/// A cursor over DER-encoded elements: only what reading a certificate's signature algorithm
/// needs.
struct Der<'a>(&'a [u8]);

impl<'a> Der<'a> {
    /// The next element: its tag and contents. `None` at the end, or when the encoding is not
    /// valid DER with a low tag number.
    fn read(&mut self) -> Option<(u8, &'a [u8])> {
        let (&tag, rest) = self.0.split_first()?;
        if tag & 0x1f == 0x1f {
            return None;
        }
        let (&first, rest) = rest.split_first()?;
        let (length, rest) = if first < 0x80 {
            (usize::from(first), rest)
        } else {
            // The long form, with the number of length bytes first. DER has no indefinite
            // length (0x80).
            let count = usize::from(first & 0x7f);
            if count == 0 || count > size_of::<usize>() || rest.len() < count {
                return None;
            }
            let (bytes, rest) = rest.split_at(count);
            let length = bytes
                .iter()
                .fold(0_usize, |length, &byte| (length << 8) | usize::from(byte));
            (length, rest)
        };
        if rest.len() < length {
            return None;
        }
        let (contents, rest) = rest.split_at(length);
        self.0 = rest;
        Some((tag, contents))
    }

    /// The contents of the next element, if it has `tag`.
    fn expect(&mut self, tag: u8) -> Option<&'a [u8]> {
        match self.read()? {
            (found, contents) if found == tag => Some(contents),
            _ => None,
        }
    }
}

/// Object identifiers, as the contents of their DER encoding.
mod oid {
    // PKCS #1 (RFC 8017): 1.2.840.113549.1.1.*
    pub(super) const MD5_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x04];
    pub(super) const SHA1_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05];
    pub(super) const RSASSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a];
    pub(super) const SHA256_WITH_RSA: &[u8] =
        &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
    pub(super) const SHA384_WITH_RSA: &[u8] =
        &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
    pub(super) const SHA512_WITH_RSA: &[u8] =
        &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
    pub(super) const SHA224_WITH_RSA: &[u8] =
        &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0e];

    // ECDSA (RFC 5758): 1.2.840.10045.4.1 and 1.2.840.10045.4.3.*
    pub(super) const ECDSA_WITH_SHA1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x01];
    pub(super) const ECDSA_WITH_SHA224: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x01];
    pub(super) const ECDSA_WITH_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
    pub(super) const ECDSA_WITH_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
    pub(super) const ECDSA_WITH_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x04];

    // DSA: 1.2.840.10040.4.3 and 2.16.840.1.101.3.4.3.*
    pub(super) const DSA_WITH_SHA1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x38, 0x04, 0x03];
    pub(super) const DSA_WITH_SHA224: &[u8] =
        &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x01];
    pub(super) const DSA_WITH_SHA256: &[u8] =
        &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x02];
    pub(super) const DSA_WITH_SHA384: &[u8] =
        &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x03];
    pub(super) const DSA_WITH_SHA512: &[u8] =
        &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x04];

    // Hashes: 1.2.840.113549.2.5, 1.3.14.3.2.26 and 2.16.840.1.101.3.4.2.*
    pub(super) const MD5: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x05];
    pub(super) const SHA1: &[u8] = &[0x2b, 0x0e, 0x03, 0x02, 0x1a];
    pub(super) const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
    pub(super) const SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
    pub(super) const SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];
    pub(super) const SHA224: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x04];
}

#[cfg(test)]
mod tests {
    use super::*;
    use EndPointHash::{Sha224, Sha256, Sha384, Sha512};
    use proptest::prelude::*;
    use rcgen::{
        CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256, PKCS_ECDSA_P384_SHA384, PKCS_ED25519,
        SignatureAlgorithm,
    };

    /// The DER encoding of an element.
    fn der(tag: u8, contents: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        match contents.len() {
            len @ 0..0x80 => out.push(len as u8),
            len => {
                let bytes: Vec<u8> = len
                    .to_be_bytes()
                    .into_iter()
                    .skip_while(|&b| b == 0)
                    .collect();
                out.push(0x80 | bytes.len() as u8);
                out.extend(bytes);
            }
        }
        out.extend_from_slice(contents);
        out
    }

    fn sequence(elements: &[&[u8]]) -> Vec<u8> {
        der(SEQUENCE, &elements.concat())
    }

    /// An object identifier from its dotted form, encoded independently of the constants above.
    fn oid(dotted: &str) -> Vec<u8> {
        let arcs: Vec<u64> = dotted.split('.').map(|arc| arc.parse().unwrap()).collect();
        let mut contents = vec![(arcs[0] * 40 + arcs[1]) as u8];
        for &arc in &arcs[2..] {
            let mut groups = vec![(arc & 0x7f) as u8];
            let mut rest = arc >> 7;
            while rest > 0 {
                groups.push((rest & 0x7f) as u8 | 0x80);
                rest >>= 7;
            }
            contents.extend(groups.into_iter().rev());
        }
        der(OBJECT_IDENTIFIER, &contents)
    }

    const NULL: &[u8] = &[0x05, 0x00];

    /// A certificate-shaped structure signed with `algorithm` (an encoded AlgorithmIdentifier).
    fn certificate(algorithm: &[u8]) -> Vec<u8> {
        let tbs = sequence(&[&der(0x02, &[0x01]), &der(0x0c, b"a made-up certificate")]);
        let signature = der(0x03, &[0x00, 0x5a, 0x5a]);
        sequence(&[&tbs, algorithm, &signature])
    }

    fn signed_with(dotted: &str) -> Vec<u8> {
        certificate(&sequence(&[&oid(dotted), NULL]))
    }

    fn pss(parameters: &[&[u8]]) -> Vec<u8> {
        certificate(&sequence(&[
            &oid("1.2.840.113549.1.1.10"),
            &sequence(parameters),
        ]))
    }

    /// RSASSA-PSS parameters naming `hash`.
    fn pss_with(hash: &str) -> Vec<u8> {
        let hash_algorithm = der(HASH_ALGORITHM, &sequence(&[&oid(hash), NULL]));
        let salt_length = der(0xa2, &der(0x02, &[0x20]));
        pss(&[&hash_algorithm, &salt_length])
    }

    #[test]
    fn the_hash_follows_the_signature_algorithm() {
        let cases = [
            // MD5 and SHA-1 are replaced by SHA-256 (RFC 5929, section 4.1).
            ("1.2.840.113549.1.1.4", "md5WithRSAEncryption", Sha256),
            ("1.2.840.113549.1.1.5", "sha1WithRSAEncryption", Sha256),
            ("1.2.840.10045.4.1", "ecdsa-with-SHA1", Sha256),
            ("1.2.840.10040.4.3", "dsa-with-sha1", Sha256),
            // Every other hash is used as it is.
            ("1.2.840.113549.1.1.14", "sha224WithRSAEncryption", Sha224),
            ("1.2.840.113549.1.1.11", "sha256WithRSAEncryption", Sha256),
            ("1.2.840.113549.1.1.12", "sha384WithRSAEncryption", Sha384),
            ("1.2.840.113549.1.1.13", "sha512WithRSAEncryption", Sha512),
            ("1.2.840.10045.4.3.1", "ecdsa-with-SHA224", Sha224),
            ("1.2.840.10045.4.3.2", "ecdsa-with-SHA256", Sha256),
            ("1.2.840.10045.4.3.3", "ecdsa-with-SHA384", Sha384),
            ("1.2.840.10045.4.3.4", "ecdsa-with-SHA512", Sha512),
            ("2.16.840.1.101.3.4.3.1", "dsa-with-sha224", Sha224),
            ("2.16.840.1.101.3.4.3.2", "dsa-with-sha256", Sha256),
            ("2.16.840.1.101.3.4.3.3", "dsa-with-sha384", Sha384),
            ("2.16.840.1.101.3.4.3.4", "dsa-with-sha512", Sha512),
        ];
        for (dotted, name, expected) in cases {
            assert_eq!(
                end_point_hash(&signed_with(dotted)),
                Some(expected),
                "{name}"
            );
            // Without the NULL parameters too, as ECDSA and DSA encode them.
            let bare = certificate(&sequence(&[&oid(dotted)]));
            assert_eq!(end_point_hash(&bare), Some(expected), "{name}");
        }
    }

    #[test]
    fn rsassa_pss_takes_the_hash_from_its_parameters() {
        let cases = [
            ("1.2.840.113549.2.5", Sha256),
            ("1.3.14.3.2.26", Sha256),
            ("2.16.840.1.101.3.4.2.4", Sha224),
            ("2.16.840.1.101.3.4.2.1", Sha256),
            ("2.16.840.1.101.3.4.2.2", Sha384),
            ("2.16.840.1.101.3.4.2.3", Sha512),
        ];
        for (hash, expected) in cases {
            assert_eq!(end_point_hash(&pss_with(hash)), Some(expected), "{hash}");
        }
        // The default hash is SHA-1, which becomes SHA-256.
        assert_eq!(end_point_hash(&pss(&[])), Some(Sha256));
        let salt_only = der(0xa2, &der(0x02, &[0x20]));
        assert_eq!(end_point_hash(&pss(&[&salt_only])), Some(Sha256));
        // SHA3-256 (2.16.840.1.101.3.4.2.8) is not used for channel binding.
        assert_eq!(end_point_hash(&pss_with("2.16.840.1.101.3.4.2.8")), None);
        // PSS needs its parameters.
        let without = certificate(&sequence(&[&oid("1.2.840.113549.1.1.10")]));
        assert_eq!(end_point_hash(&without), None);
        let broken_hash = der(HASH_ALGORITHM, &der(0x02, &[0x01]));
        assert_eq!(end_point_hash(&pss(&[&broken_hash])), None);
    }

    #[test]
    fn algorithms_without_a_hash_have_no_binding() {
        for (dotted, name) in [
            ("1.3.101.112", "Ed25519"),
            ("1.3.101.113", "Ed448"),
            ("2.16.840.1.101.3.4.3.10", "ecdsa-with-sha3-256"),
            ("1.2.840.113549.1.1.1", "rsaEncryption"),
        ] {
            let certificate = signed_with(dotted);
            assert_eq!(end_point_hash(&certificate), None, "{name}");
            assert_eq!(tls_server_end_point(&certificate), None, "{name}");
        }
    }

    #[test]
    fn the_binding_is_the_hash_of_the_whole_certificate() {
        type Hash = fn(&[u8]) -> Vec<u8>;
        let cases: [(&str, Hash); 4] = [
            ("1.2.840.113549.1.1.14", |c| {
                sha2::Sha224::digest(c).to_vec()
            }),
            ("1.2.840.113549.1.1.5", |c| sha2::Sha256::digest(c).to_vec()),
            ("1.2.840.113549.1.1.12", |c| {
                sha2::Sha384::digest(c).to_vec()
            }),
            ("1.2.840.113549.1.1.13", |c| {
                sha2::Sha512::digest(c).to_vec()
            }),
        ];
        for (dotted, hash) in cases {
            let certificate = signed_with(dotted);
            let binding = tls_server_end_point(&certificate).unwrap();
            assert_eq!(binding, hash(&certificate), "{dotted}");
        }
        assert_eq!(
            tls_server_end_point(&signed_with("1.2.840.113549.1.1.11"))
                .unwrap()
                .len(),
            32
        );
    }

    #[test]
    fn real_certificates_are_read() {
        let cases: [(&'static SignatureAlgorithm, Option<EndPointHash>); 3] = [
            (&PKCS_ECDSA_P256_SHA256, Some(Sha256)),
            (&PKCS_ECDSA_P384_SHA384, Some(Sha384)),
            (&PKCS_ED25519, None),
        ];
        for (algorithm, expected) in cases {
            let key = KeyPair::generate_for(algorithm).unwrap();
            let params = CertificateParams::new(vec!["db.test".to_owned()]).unwrap();
            let certificate = params.self_signed(&key).unwrap();
            assert_eq!(end_point_hash(certificate.der()), expected, "{algorithm:?}");
        }
    }

    #[test]
    fn lengths_in_the_long_form_are_read() {
        // A certificate over 127 and 255 bytes long needs one and two length bytes.
        for size in [200, 70_000] {
            let tbs = sequence(&[&der(0x04, &vec![0x11; size])]);
            let algorithm = sequence(&[&oid("1.2.840.10045.4.3.3")]);
            let certificate = sequence(&[&tbs, &algorithm, &der(0x03, &[0x00])]);
            assert_eq!(end_point_hash(&certificate), Some(Sha384), "{size}");
        }
    }

    #[test]
    fn malformed_certificates_have_no_binding() {
        let good = signed_with("1.2.840.113549.1.1.11");
        let algorithm = sequence(&[&oid("1.2.840.113549.1.1.11")]);
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("empty", vec![]),
            ("not a sequence", der(0x04, &good)),
            ("truncated", good[..good.len() - 1].to_vec()),
            (
                "indefinite length",
                [&[SEQUENCE, 0x80][..], &good[2..]].concat(),
            ),
            (
                "length too long",
                vec![SEQUENCE, 0x89, 1, 2, 3, 4, 5, 6, 7, 8, 9],
            ),
            ("length bytes missing", vec![SEQUENCE, 0x82, 0x01]),
            ("high tag number", vec![0x1f, 0x01, 0x00]),
            ("no tag length", vec![SEQUENCE]),
            ("no algorithm", sequence(&[&sequence(&[])])),
            (
                "algorithm not a sequence",
                sequence(&[&sequence(&[]), &oid("1.2.3")]),
            ),
            (
                "algorithm without an identifier",
                sequence(&[&sequence(&[]), &sequence(&[NULL])]),
            ),
            (
                "pss parameters not a sequence",
                certificate(&sequence(&[&oid("1.2.840.113549.1.1.10"), NULL])),
            ),
            ("algorithm alone", algorithm),
        ];
        for (name, bytes) in cases {
            assert_eq!(end_point_hash(&bytes), None, "{name}");
        }
    }

    #[test]
    fn the_object_identifiers_match_their_dotted_form() {
        let encoded = |c: &[u8]| der(OBJECT_IDENTIFIER, c);
        for (constant, dotted) in [
            (oid::MD5_WITH_RSA, "1.2.840.113549.1.1.4"),
            (oid::RSASSA_PSS, "1.2.840.113549.1.1.10"),
            (oid::SHA1, "1.3.14.3.2.26"),
            (oid::SHA512, "2.16.840.1.101.3.4.2.3"),
            (oid::DSA_WITH_SHA512, "2.16.840.1.101.3.4.3.4"),
        ] {
            assert_eq!(encoded(constant), oid(dotted), "{dotted}");
        }
    }

    proptest! {
        /// Reading never panics, whatever the server sends.
        #[test]
        fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = tls_server_end_point(&bytes);
        }

        /// Whatever comes before the signature algorithm, the same algorithm gives the same
        /// hash.
        #[test]
        fn the_certificate_body_does_not_matter(body in proptest::collection::vec(any::<u8>(), 0..2048)) {
            let tbs = der(SEQUENCE, &body);
            let algorithm = sequence(&[&oid("1.2.840.113549.1.1.13"), NULL]);
            let certificate = sequence(&[&tbs, &algorithm, &der(0x03, &[0x00])]);
            prop_assert_eq!(end_point_hash(&certificate), Some(Sha512));
        }
    }
}
