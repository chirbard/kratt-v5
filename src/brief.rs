use serde::Deserialize;

use crate::MainResult;
use crate::policy::Policy;

pub struct Brief {
    pub text: String,
    pub policy: Policy,
    pub has_policy: bool,
}

#[derive(Default, Deserialize)]
struct Frontmatter {
    #[serde(default)]
    policy: Option<Policy>,
}

pub fn parse(markdown: &str) -> MainResult<Brief> {
    let normalized = markdown.replace("\r\n", "\n");
    let normalized = normalized.trim_start_matches('\u{feff}');
    let Some(rest) = normalized.strip_prefix("---\n") else {
        return Ok(Brief {
            text: markdown.into(),
            policy: Policy::default(),
            has_policy: false,
        });
    };
    let mut yaml = String::new();
    let mut lines = rest.split_inclusive('\n');
    for line in lines.by_ref() {
        if line.trim_end_matches('\n') == "---" {
            let metadata: Frontmatter = if yaml.trim().is_empty() {
                Frontmatter::default()
            } else {
                serde_yaml_ng::from_str(&yaml)?
            };
            let mut policy = Policy::default();
            let has_policy = metadata.policy.is_some();
            if let Some(explicit) = metadata.policy {
                policy = explicit;
            }
            return Ok(Brief {
                text: lines.collect(),
                has_policy,
                policy,
            });
        }
        yaml.push_str(line);
    }
    Err("brief has unclosed YAML frontmatter".into())
}
#[cfg(test)]
mod tests {
    use super::parse;
    use crate::MainResult;

    #[test]
    fn only_explicit_policy_replaces_inherited_policy() -> MainResult<()> {
        assert!(!parse("plain")?.has_policy);
        assert!(!parse("---\ntitle: Metadata\n---\ntext")?.has_policy);
        assert!(parse("---\r\npolicy: {}\r\n---\r\ntext")?.has_policy);
        Ok(())
    }

    #[test]
    fn defaults_and_explicit_read_only() -> MainResult<()> {
        let plain = parse("# survey\n")?;
        assert_eq!(plain.text, "# survey\n");
        assert_eq!(plain.policy.allow_write, ["."]);
        assert!(!plain.policy.allow_network);
        let brief = parse("---\npolicy:\n  allow_write: []\n---\nSurvey\n")?;
        assert!(brief.policy.allow_write.is_empty());
        assert_eq!(brief.text, "Survey\n");
        Ok(())
    }

    #[test]
    fn yaml_lists_crlf_and_other_metadata() -> MainResult<()> {
        let brief = parse(
            "---\r\ntitle: Test\r\npolicy:\r\n  allow_commands: ['git commit']\r\n  allow_network: true\r\n---\r\nDo it\r\n",
        )?;
        assert_eq!(brief.policy.allow_commands, ["git commit"]);
        assert!(brief.policy.allow_network);
        assert_eq!(brief.text, "Do it\n");
        Ok(())
    }

    #[test]
    fn malformed_policy_fails_closed() {
        for text in [
            "---\npolicy: [bad]\n---\n",
            "---\npolicy:\n  allow_network: maybe\n---\n",
            "---\npolicy:\n  allow_writes: ['.']\n---\n",
            "---\npolicy: {}\nmissing delimiter",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
