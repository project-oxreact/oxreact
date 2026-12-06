// SPDX-License-Identifier: MIT
//! A build edits this record in the runtime's read-only data before signing.
//! Its position within that section depends on the target and linker.

const PREFIX: &[u8; 31] = b"StrangeQuark.RuntimeHooks/0001=";

/// The final byte selects the policy. The version is part of the prefix, so a
/// builder only personalizes runtime templates whose format it understands.
pub const RUNTIME_HOOK_TEMPLATE: [u8; 32] = RuntimeHooks::Template.record();

/// Policy encoded in the running executable, independently of pack selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeHooks {
    /// The unpersonalized runtime used by dev and standalone pack tools.
    Template,
    /// A built application with developer hooks disabled.
    Disabled,
    /// A built application whose author opted into developer hooks.
    Enabled,
}

impl RuntimeHooks {
    /// The complete record written before the executable is signed.
    pub const fn record(self) -> [u8; 32] {
        let mut bytes = [0; 32];
        bytes
            .first_chunk_mut::<31>()
            .unwrap()
            .copy_from_slice(PREFIX);
        bytes[31] = match self {
            Self::Template => b'T',
            Self::Disabled => b'0',
            Self::Enabled => b'1',
        };
        bytes
    }

    /// Read the policy this particular executable was built with. Invalid
    /// records, including an unknown version, have no developer privileges.
    pub fn current() -> Self {
        static RECORD: [u8; 32] = RUNTIME_HOOK_TEMPLATE;
        Self::decode(std::hint::black_box(&RECORD))
    }

    fn decode(bytes: &[u8; 32]) -> Self {
        if bytes.starts_with(PREFIX) {
            match bytes[31] {
                b'T' => return Self::Template,
                b'1' => return Self::Enabled,
                _ => {}
            }
        }
        Self::Disabled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policies_round_trip_and_unknown_records_disable_hooks() {
        for policy in [
            RuntimeHooks::Template,
            RuntimeHooks::Enabled,
            RuntimeHooks::Disabled,
        ] {
            assert_eq!(RuntimeHooks::decode(&policy.record()), policy);
        }
        for i in 0..RUNTIME_HOOK_TEMPLATE.len() {
            let mut invalid = RUNTIME_HOOK_TEMPLATE;
            invalid[i] = 0;
            assert_eq!(RuntimeHooks::decode(&invalid), RuntimeHooks::Disabled);
        }
    }
}
