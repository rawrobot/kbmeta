//! `config`: print the effective settings and where each value comes from.

use crate::config::ConfigFile;
use anyhow::Result;
use clap::Args;

#[derive(Args)]
pub struct ShowConfig {}

impl ShowConfig {
    /// Print the settings as TOML grouped by section, each line commented
    /// with its source (`env`, `file`, `default`). Unset optional keys are
    /// printed as comments. Flags of other commands still override these.
    pub fn run(self, cfg: &ConfigFile) -> Result<()> {
        print!("{}", Self::render(cfg));
        Ok(())
    }

    fn render(cfg: &ConfigFile) -> String {
        let origin = cfg
            .origin
            .as_ref()
            .map_or("none".to_string(), |p| p.display().to_string());
        let mut out = format!("# root: {}\n# config: {origin}\n", cfg.root.display());
        let mut section = "";
        for e in cfg.effective() {
            let (sec, name) = e.key.split_once('.').unwrap_or(("", e.key));
            if sec != section {
                out.push_str(&format!("\n[{sec}]\n"));
                section = sec;
            }
            match e.value {
                Some(v) => out.push_str(&format!("{name} = {v}  # {}\n", e.source.as_str())),
                None => out.push_str(&format!("# {name} = (unset)\n")),
            }
        }
        let source = if cfg.prompts.is_empty() {
            "default"
        } else {
            "file"
        };
        out.push_str("\n[prompts]\n");
        for (alias, path) in cfg.prompt_list() {
            out.push_str(&format!(
                "{alias} = {:?}  # {source}\n",
                path.display().to_string()
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn renders_sections_and_sources() {
        let cfg = ConfigFile::parse("[run]\nmax_chars = 4000\n", Path::new("/kb")).unwrap();
        let text = ShowConfig::render(&cfg);
        assert!(text.starts_with("# root: /kb\n# config: none\n"), "{text}");
        assert!(
            text.contains("\n[run]\nmax_chars = 4000  # file\n"),
            "{text}"
        );
        assert!(text.contains("# archive = (unset)"), "{text}");
        assert!(
            text.contains("model = \"local-model\"  # default"),
            "{text}"
        );
        assert!(
            text.contains(
                "\n[prompts]\ndefault = \"/kb/.kb-meta/pipeline/prompt.md\"  # default\n"
            ),
            "{text}"
        );
        let cfg = ConfigFile::parse("[prompts]\nt = \"t.md\"\n", Path::new("/kb")).unwrap();
        let text = ShowConfig::render(&cfg);
        assert!(text.contains("t = \"/kb/t.md\"  # file"), "{text}");
    }
}
