//! Subcommands other than `record` and `run`.

pub mod archive;
pub mod destinations;
pub mod devices;
pub mod secret;
pub mod validate;

/// Group label shown by `devices` and `record`.
pub fn group_label(g: scribehook_core::settings::MicGroup) -> &'static str {
    use scribehook_core::settings::MicGroup;
    match g {
        MicGroup::Preferred => "preferred",
        MicGroup::Neutral => "neutral",
        MicGroup::Blocked => "blocked",
    }
}
