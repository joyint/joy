// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Who made a plugin file. The last section of the file is a custom section
//! with an Ed25519 signature over every byte in front of it.

use joy_crypt::identity::{Keypair, PublicKey};

const SIGNATURE: usize = 64;
/// A custom section: its kind, the length of the rest, the length of the name
/// and the name.
const HEAD: &[u8] = b"\x00\x4e\x0djoy:signature";

/// The makers joy knows, each with the public half of its key in hex.
const KNOWN: &[(&str, &str)] = &[(
    JOYINT,
    "65eebece63d60cbc23b04c5ea8e61184e327c707c0e733656ad4239d19d8f131",
)];

/// Who ships the built-in plugins. The name keys the permissions and the
/// credentials kept for them, so it does not change; people read [`shown`].
pub const JOYINT: &str = "Joyint";

/// The name of `maker` as people read it.
pub fn shown(maker: &str) -> &str {
    match maker == JOYINT {
        true => "Joydev GmbH",
        false => maker,
    }
}

/// Somebody whose signature counts.
pub struct Maker {
    pub name: String,
    pub key: PublicKey,
}

/// The makers this joy knows.
pub fn known() -> Vec<Maker> {
    KNOWN
        .iter()
        .filter_map(|(name, key)| {
            Some(Maker {
                name: name.to_string(),
                key: PublicKey::from_hex(key).ok()?,
            })
        })
        .collect()
}

/// The one of `makers` who signed the module, `None` without a valid signature.
pub fn maker<'a>(module: &[u8], makers: &'a [Maker]) -> Option<&'a str> {
    let (signed, signature) = split(module)?;
    makers
        .iter()
        .find(|maker| maker.key.verify(signed, signature).is_ok())
        .map(|maker| maker.name.as_str())
}

/// The module with a signature, in place of one it may have had.
pub fn sign(module: &[u8], key: &Keypair) -> Vec<u8> {
    let plain = split(module).map_or(module, |(plain, _)| plain);
    [plain, HEAD, &key.sign(plain)].concat()
}

fn split(module: &[u8]) -> Option<(&[u8], &[u8])> {
    let (rest, signature) = module.split_at_checked(module.len().checked_sub(SIGNATURE)?)?;
    Some((rest.strip_suffix(HEAD)?, signature))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn maker_of(name: &str, key: &Keypair) -> Maker {
        Maker {
            name: name.into(),
            key: key.public_key(),
        }
    }

    #[test]
    fn a_signature_names_its_maker_and_covers_every_byte() {
        let (ours, other) = (Keypair::from_random(), Keypair::from_random());
        let makers = [maker_of("Other", &other), maker_of("Example", &ours)];
        let signed = sign(b"\0asm module", &ours);
        assert_eq!(maker(&signed, &makers), Some("Example"));
        assert_eq!(maker(&signed, &makers[..1]), None);
        for at in 0..signed.len() {
            let mut changed = signed.clone();
            changed[at] ^= 1;
            assert_eq!(maker(&changed, &makers), None, "byte {at}");
        }
        assert_eq!(maker(&[&signed[..], b"x"].concat(), &makers), None);
    }

    #[test]
    fn a_file_without_a_signature_has_no_maker() {
        let makers = [maker_of("Example", &Keypair::from_random())];
        for module in [&b""[..], b"\0asm", &[0; 200], &[HEAD, &[0; 64]].concat()] {
            assert_eq!(maker(module, &makers), None);
        }
    }

    #[test]
    fn signing_again_replaces_the_signature() {
        let key = Keypair::from_random();
        let signed = sign(b"\0asm module", &Keypair::from_random());
        assert_eq!(sign(&signed, &key), sign(b"\0asm module", &key));
    }

    #[test]
    fn the_signature_is_a_section_other_tools_step_over() {
        let empty = b"\0asm\x0d\0\x01\0";
        let signed = sign(empty, &Keypair::from_random());
        let sections: Vec<_> = wasmparser::Parser::new(0)
            .parse_all(&signed)
            .map(|payload| payload.unwrap())
            .collect();
        assert!(sections.iter().any(|section| matches!(
            section,
            wasmparser::Payload::CustomSection(own)
                if own.name() == "joy:signature" && own.data().len() == SIGNATURE
        )));
    }

    #[test]
    fn the_shipper_is_read_as_its_company_and_kept_under_its_key() {
        assert_eq!(shown(JOYINT), "Joydev GmbH");
        assert_eq!(shown("Example"), "Example");
        assert_eq!(JOYINT, "Joyint");
    }

    #[test]
    fn every_known_key_can_be_read() {
        assert_eq!(known().len(), KNOWN.len());
    }

    #[test]
    fn the_shipper_is_known_and_a_module_of_another_key_has_no_maker() {
        let makers = known();
        assert!(makers.iter().any(|maker| maker.name == JOYINT));
        let signed = sign(b"\0asm module", &Keypair::from_random());
        assert_eq!(maker(&signed, &makers), None);
    }
}
