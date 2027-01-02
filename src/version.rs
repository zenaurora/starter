use anyhow::{Context, ensure};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    core: [u64; 3],
    stage: Stage,
}

// Derived ordering compares the core first, then puts a stable release
// after all its candidates. Spelling breaks ties between rc01 and rc1.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Candidate(ReleaseCandidate),
    Stable,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReleaseCandidate {
    num: u64,
    digits: String,
}

fn number(text: &str) -> anyhow::Result<u64> {
    ensure!(
        !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()),
        "expected ASCII digits"
    );
    text.parse().context("version number overflow")
}

impl Version {
    /// Only accept Starter's own release tags: [v]major.minor.patch[-rcN].
    pub fn parse(version: &str) -> anyhow::Result<Self> {
        let tag = version.strip_prefix('v').unwrap_or(version);
        let (base, stage) = match tag.split_once("-rc") {
            None => (tag, Stage::Stable),
            Some((base, digits)) => (
                base,
                Stage::Candidate(ReleaseCandidate {
                    num: number(digits)?,
                    digits: digits.to_owned(),
                }),
            ),
        };
        let mut parts = base.split('.');
        let mut core = [0; 3];
        for component in &mut core {
            let text = parts.next().context("missing version component")?;
            ensure!(
                text == "0" || !text.starts_with('0'),
                "leading zero in version"
            );
            *component = number(text)?;
        }
        ensure!(parts.next().is_none(), "unexpected version suffix");
        Ok(Self { core, stage })
    }

    pub fn is_prerelease(&self) -> bool {
        matches!(self.stage, Stage::Candidate(_))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [major, minor, patch] = self.core;
        write!(f, "{major}.{minor}.{patch}")?;
        if let Stage::Candidate(rc) = &self.stage {
            write!(f, "-rc{}", rc.digits)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_requires_a_complete_valid_string() {
        for invalid in [
            "0.3.0junk",
            "0.3.0/evil",
            "0.3.0.1",
            "0.3.0-rc",
            "0.3.0-rc1junk",
            "01.3.0",
        ] {
            assert!(Version::parse(invalid).is_err(), "{invalid}");
        }
        assert!(Version::parse("v0.3.0").unwrap() < Version::parse("0.10.0").unwrap());
        assert!(Version::parse("0.3.0-rc2").unwrap() < Version::parse("0.3.0").unwrap());
    }

    use proptest::prelude::*;

    proptest! {
        #[test]
        fn release_tags_round_trip_and_order_numerically(
            [a, b, c, x, y] in any::<[u64; 5]>(), padding in 0..5usize
        ) {
            let tag = format!("{a}.{b}.{c}");
            let release = Version::parse(&format!("v{tag}")).unwrap();
            prop_assert!(!release.is_prerelease());
            prop_assert_eq!(release.to_string(), tag.clone());
            let candidate = |n| format!("{tag}-rc{}{n}", "0".repeat(padding));
            let first = Version::parse(&candidate(x)).unwrap();
            let second = Version::parse(&candidate(y)).unwrap();
            prop_assert!(first.is_prerelease() && first < release);
            prop_assert_eq!(first.cmp(&second), x.cmp(&y));
            prop_assert_eq!(first.to_string(), candidate(x));
            let other = Version::parse(&format!("{a}.{x}.{y}")).unwrap();
            prop_assert_eq!(release.cmp(&other), (b, c).cmp(&(x, y)));
        }

        #[test]
        fn invalid_component_never_turns_into_an_update(n in any::<u64>(), bad in "[^0-9]{1,8}") {
            for part in [
                format!("0{n}"),
                format!("+{n}"),
                format!("{bad}{n}"),
                format!("{}{n}", u64::MAX),
            ] {
                let tag = format!("1.{part}.0");
                prop_assert!(Version::parse(&tag).is_err(), "{}", tag);
            }
        }
    }
}
