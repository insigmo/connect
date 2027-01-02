//! Settings given at the start: command line, environment and build.

use std::{
    ffi::{OsStr, OsString},
    net::Ipv4Addr,
    path::PathBuf,
};

use connect_net::{RelayUrl, Relays};

/// The relays of a build without other settings. A release sets
/// `CONNECT_DEFAULT_RELAYS` while it is compiled.
const DEFAULT_RELAYS: &str = match option_env!("CONNECT_DEFAULT_RELAYS") {
    Some(relays) => relays,
    None => PUBLIC_RELAYS,
};

/// The servers of iroh's authors, for development only.
const PUBLIC_RELAYS: &str = "public-for-development";
const NO_RELAYS: &str = "none";

const LINK_PREFIX: &str = "connect://";

/// How to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Options {
    /// Folder of the profile instead of the usual one, for example for a second
    /// profile on the same computer. `--profile` or `CONNECT_PROFILE`.
    pub(crate) profile: Option<PathBuf>,
    /// `--relays` or `CONNECT_RELAYS`: addresses with commas between them,
    /// `none` or `public-for-development`.
    pub(crate) relays: Relays,
    /// The relays were named at the start, so those of the settings do not count.
    pub(crate) fixed_relays: bool,
    /// `--loopback` or `CONNECT_LOOPBACK=1`: no connections outside of this
    /// computer, except to relays. For tests.
    pub(crate) loopback: bool,
    /// The invite that the user opened.
    pub(crate) invite: Option<String>,
}

/// An unknown argument, or a value that cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BadOptions;

impl Options {
    /// Reads the arguments, without the name of the program. They have
    /// precedence over the environment.
    pub(crate) fn read(
        arguments: impl IntoIterator<Item = OsString>,
        environment: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self, BadOptions> {
        let mut profile = environment("CONNECT_PROFILE").filter(|path| !path.is_empty());
        let mut relays = environment("CONNECT_RELAYS").filter(|relays| !relays.is_empty());
        let mut loopback = environment("CONNECT_LOOPBACK").is_some_and(|value| value == "1");
        let mut invite = None;

        let mut arguments = arguments.into_iter();
        while let Some(argument) = arguments.next() {
            match argument.to_str() {
                Some("--profile") => profile = Some(arguments.next().ok_or(BadOptions)?),
                Some("--relays") => relays = Some(arguments.next().ok_or(BadOptions)?),
                Some("--loopback") => loopback = true,
                Some(link) if is_link(link) => invite = Some(link.to_owned()),
                // Older versions of macOS add the number of the process.
                Some(number) if number.starts_with("-psn_") => {}
                _ => return Err(BadOptions),
            }
        }
        let fixed_relays = relays.is_some();
        let relays = relays
            .as_deref()
            .map_or(Some(DEFAULT_RELAYS), OsStr::to_str);
        Ok(Self {
            profile: profile
                .map(std::path::absolute)
                .transpose()
                .map_err(|_| BadOptions)?,
            relays: parse_relays(relays.ok_or(BadOptions)?)?,
            fixed_relays,
            loopback,
            invite,
        })
    }

    pub(crate) fn network(&self) -> connect_net::Config {
        let mut config = connect_net::Config::new(self.relays.clone());
        if self.loopback {
            config.bind = vec![(Ipv4Addr::LOCALHOST, 0).into()];
        }
        config
    }
}

/// Finds a setting in lines of the form `NAME=value`, which take the place of the
/// environment in tests on a phone.
#[cfg(any(test, all(target_os = "android", debug_assertions)))]
pub(crate) fn test_setting(text: &str, name: &str) -> Option<String> {
    let value = |line: &str| {
        let (known, value) = line.split_once('=')?;
        (known.trim() == name).then(|| value.trim().to_owned())
    };
    text.lines().find_map(value)
}

/// The invite among the arguments of a second start, which only passes it on.
pub(crate) fn invite_among(arguments: &[String]) -> Option<String> {
    arguments.iter().find(|text| is_link(text)).cloned()
}

fn is_link(text: &str) -> bool {
    text.get(..LINK_PREFIX.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(LINK_PREFIX))
}

/// The most relays that a user can name.
const MAX_OWN_RELAYS: usize = 4;

/// Reads the relays that the user has set, addresses on separate lines or with
/// commas between them. Nothing for a text without any.
pub(crate) fn own_relays(text: &str) -> Result<Option<Relays>, BadOptions> {
    let urls: Vec<_> = text
        .split([',', '\n'])
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .collect();
    if urls.len() > MAX_OWN_RELAYS {
        return Err(BadOptions);
    }
    let urls: Result<Vec<_>, _> = urls.into_iter().map(parse_relay).collect();
    let urls = urls?;
    Ok((!urls.is_empty()).then_some(Relays::Urls(urls)))
}

fn parse_relays(text: &str) -> Result<Relays, BadOptions> {
    match text.trim() {
        NO_RELAYS => Ok(Relays::None),
        PUBLIC_RELAYS => Ok(Relays::PublicForDevelopment),
        urls => {
            let urls: Result<Vec<_>, _> = urls.split(',').map(parse_relay).collect();
            urls.map(Relays::Urls)
        }
    }
}

/// Without TLS anyone on the way could see which devices use the relay, so only
/// a relay on this computer may do without it.
fn parse_relay(text: &str) -> Result<RelayUrl, BadOptions> {
    let text = text.trim();
    let is_local = text.strip_prefix("http://").is_some_and(|rest| {
        let host = rest.split([':', '/']).next();
        host == Some("127.0.0.1") || host == Some("localhost")
    });
    if !is_local && !text.starts_with("https://") {
        return Err(BadOptions);
    }
    text.parse().map_err(|_| BadOptions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(arguments: &[&str]) -> Result<Options, BadOptions> {
        Options::read(arguments.iter().map(OsString::from), |_| None)
    }

    #[test]
    fn without_arguments_the_development_relays_are_used() {
        let options = read(&[]).unwrap();
        assert_eq!(options.relays, Relays::PublicForDevelopment);
        assert_eq!(
            (options.profile, options.loopback, options.invite),
            (None, false, None)
        );
    }

    #[test]
    fn arguments_have_precedence_over_the_environment() {
        let environment = |name: &str| {
            let value = match name {
                "CONNECT_PROFILE" => "from-environment",
                "CONNECT_RELAYS" => "none",
                "CONNECT_LOOPBACK" => "1",
                _ => return None,
            };
            Some(OsString::from(value))
        };
        let options = Options::read([], environment).unwrap();
        assert_eq!(options.relays, Relays::None);
        assert!(options.loopback && options.profile.unwrap().ends_with("from-environment"));

        let arguments = ["--profile", "given", "--relays", "https://relay.example"];
        let options = Options::read(arguments.map(OsString::from), environment).unwrap();
        let profile = options.profile.unwrap();
        assert!(profile.is_absolute() && profile.ends_with("given"));
        let relay = "https://relay.example".parse().unwrap();
        assert_eq!(options.relays, Relays::Urls(vec![relay]));
    }

    #[test]
    fn own_relays_are_checked_like_those_of_the_start() {
        let read = |text: &str| super::own_relays(text);
        assert_eq!(read(" \n "), Ok(None));
        let two = read("https://one.example\nhttps://two.example,");
        assert!(matches!(two, Ok(Some(Relays::Urls(urls))) if urls.len() == 2));
        assert_eq!(read("http://relay.example"), Err(BadOptions));
        assert_eq!(read(&"https://relay.example\n".repeat(5)), Err(BadOptions));
    }

    #[test]
    fn relays_need_encryption_unless_they_are_on_this_computer() {
        for good in [
            "https://a.example,https://b.example/",
            "http://127.0.0.1:3340",
            "http://localhost",
        ] {
            assert!(
                matches!(read(&["--relays", good]).unwrap().relays, Relays::Urls(_)),
                "{good}"
            );
        }
        for bad in [
            "",
            "http://a.example",
            "http://127.0.0.1.evil.example",
            "a.example",
            "https://a.example,,",
        ] {
            assert_eq!(read(&["--relays", bad]), Err(BadOptions), "{bad}");
        }
    }

    #[test]
    fn test_settings_take_the_place_of_the_environment() {
        let text =
            "CONNECT_RELAYS = http://127.0.0.1:3340\r\n\nCONNECT_TEST_PICK=content://a/b?c=d\n";
        let setting = |name: &str| test_setting(text, name);
        let options = Options::read([], |name| setting(name).map(OsString::from)).unwrap();
        let relay = "http://127.0.0.1:3340".parse().unwrap();
        assert_eq!(options.relays, Relays::Urls(vec![relay]));
        assert_eq!(setting("CONNECT_TEST_PICK").unwrap(), "content://a/b?c=d");
        assert_eq!(setting("CONNECT_LOOPBACK"), None);
    }

    #[test]
    fn a_link_is_an_invite_and_anything_else_is_refused() {
        let link = "Connect://invite/AgX";
        assert_eq!(read(&[link]).unwrap().invite.as_deref(), Some(link));
        for bad in [&["--unknown"][..], &["--profile"], &["file.txt"]] {
            assert_eq!(read(bad), Err(BadOptions));
        }
        let second = ["connect.exe", "--profile", "x", link].map(String::from);
        assert_eq!(invite_among(&second).as_deref(), Some(link));
        assert_eq!(invite_among(&second[..3]), None);
    }
}
