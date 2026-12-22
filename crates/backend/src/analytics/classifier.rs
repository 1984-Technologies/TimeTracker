use super::{
    model::{ActivityCategory, WorkContext},
    ports::ActivityClassifier,
};

/// Базовый классификатор на правилах.
/// Позже этот трейт можно подменить на правила компании из БД, не меняя AnalyticsEngine.
#[derive(Clone, Debug, Default)]
pub struct RuleBasedClassifier;

impl ActivityClassifier for RuleBasedClassifier {
    fn classify(&self, context: &WorkContext) -> ActivityCategory {
        classify_rules(context)
    }
}

pub(super) fn classify_rules(context: &WorkContext) -> ActivityCategory {
    let title = context
        .browser_title
        .as_deref()
        .or(context.window_title.as_deref());
    if let Some(domain) = &context.browser_domain {
        let category = classify_domain(domain, title);
        if category != ActivityCategory::Uncategorized {
            return category;
        }
    }
    classify_desktop(&context.app_id, title)
}

fn classify_domain(domain: &str, title: Option<&str>) -> ActivityCategory {
    let d = domain.to_ascii_lowercase();
    let matches_domain = |item: &&str| {
        d == *item
            || d.strip_suffix(item)
                .is_some_and(|prefix| prefix.ends_with('.'))
    };

    const DEEP_WORK_DOMAINS: &[&str] = &[
        "github.com",
        "gitlab.com",
        "bitbucket.org",
        "linear.app",
        "atlassian.net",
        "notion.so",
        "figma.com",
        "stackoverflow.com",
        "docs.rs",
        "crates.io",
        "developer.mozilla.org",
        "gemini.google.com",
        "chatgpt.com",
        "claude.ai",
        "docs.google.com",
        "sheets.google.com",
        "overleaf.com",
        "wikipedia.org",
        "arxiv.org",
        "habr.com",
        "localhost",
        "127.0.0.1",
    ];

    const COMMUNICATION_DOMAINS: &[&str] = &[
        "slack.com",
        "discord.com",
        "web.telegram.org",
        "mail.google.com",
        "outlook.live.com",
        "meet.google.com",
        "zoom.us",
        "teams.microsoft.com",
    ];

    const DISTRACTION_DOMAINS: &[&str] = &[
        "youtube.com",
        "twitch.tv",
        "reddit.com",
        "twitter.com",
        "x.com",
        "vk.com",
        "instagram.com",
        "tiktok.com",
        "netflix.com",
        "pikabu.ru",
    ];

    if DEEP_WORK_DOMAINS.iter().any(matches_domain) {
        let project = title.and_then(|title| repository_project(domain, title));
        return ActivityCategory::DeepWork { project };
    }

    if COMMUNICATION_DOMAINS.iter().any(matches_domain) {
        return ActivityCategory::Communication;
    }

    if DISTRACTION_DOMAINS.iter().any(matches_domain) {
        return ActivityCategory::Distraction;
    }

    ActivityCategory::Uncategorized
}

pub(super) fn classify_desktop(app_id: &str, title: Option<&str>) -> ActivityCategory {
    let app = app_id.trim().to_ascii_lowercase();

    const EDITORS: &[&str] = &[
        "code",
        "vscodium",
        "zed",
        "cursor",
        "idea",
        "clion",
        "rustrover",
        "pycharm",
        "webstorm",
        "goland",
        "nvim",
        "vim",
        "emacs",
    ];
    const WORK_TOOLS: &[&str] = &[
        "alacritty",
        "kitty",
        "wezterm",
        "iterm",
        "terminal",
        "konsole",
        "ghostty",
        "figma",
        "blender",
        "obsidian",
        "docker",
        "postman",
        "chatgpt",
        "com.openai.chat",
        "com.openai.chatgpt",
        "com.mitchellh.ghostty",
        "org.gnome.terminal",
        "org.kde.konsole",
        "md.obsidian",
        "com.getpostman.postman",
    ];

    const MESSENGERS_AND_CALLS: &[&str] = &[
        "telegram",
        "slack",
        "discord",
        "zoom",
        "thunderbird",
        "skype",
        "teams",
        "element",
        "org.telegram.desktop",
        "com.tdesktop.telegram",
        "com.slack.slack",
        "com.discordapp.discord",
        "us.zoom.zoom",
        "org.mozilla.thunderbird",
        "im.riot.riot",
    ];

    const MEDIA_AND_GAMES: &[&str] = &[
        "steam",
        "vlc",
        "mpv",
        "spotify",
        "lutris",
        "com.valvesoftware.steam",
        "org.videolan.vlc",
        "io.mpv.mpv",
        "com.spotify.client",
        "net.lutris.lutris",
    ];

    let editor_id = app.strip_prefix("jetbrains-").unwrap_or(&app);
    if EDITORS.contains(&editor_id)
        || ["com.visualstudio.code", "dev.zed.zed"].contains(&app.as_str())
    {
        let project = title.and_then(extract_workspace_from_title);
        return ActivityCategory::DeepWork { project };
    }
    if WORK_TOOLS.contains(&app.as_str()) {
        let project = if ["konsole", "org.kde.konsole"].contains(&app.as_str()) {
            title.and_then(extract_workspace_from_title)
        } else {
            None
        };
        return ActivityCategory::DeepWork { project };
    }
    if MESSENGERS_AND_CALLS.contains(&app.as_str()) || app.starts_with("org.telegram.desktop.") {
        return ActivityCategory::Communication;
    }
    if MEDIA_AND_GAMES.contains(&app.as_str()) {
        return ActivityCategory::Distraction;
    }

    ActivityCategory::Uncategorized
}

fn is_valid_slug_part(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

const FORGES: &[&str] = &["github.com", "gitlab.com", "bitbucket.org"];

fn repository_project(domain: &str, title: &str) -> Option<String> {
    let forge_in_context = FORGES.iter().any(|host| domain.eq_ignore_ascii_case(host));

    const FORGE_ROUTES: &[&str] = &[
        "features",
        "topics",
        "marketplace",
        "settings",
        "orgs",
        "search",
        "groups",
        "explore",
        "snippets",
        "-",
    ];
    for token in title.split_whitespace().rev() {
        let token = token
            .trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '"' | '\'' | ',' | ':'));
        let address = token
            .strip_prefix("https://")
            .or_else(|| token.strip_prefix("http://"))
            .unwrap_or(token);
        let address = address.strip_prefix("www.").unwrap_or(address);
        let path = FORGES.iter().find_map(|host| {
            address
                .strip_prefix(host)
                .and_then(|path| path.strip_prefix('/'))
        });
        let mut parts = path.unwrap_or(token).split(['/', '?', '#']);
        let (Some(owner), Some(repo)) = (parts.next(), parts.next()) else {
            continue;
        };
        if path.is_none() && (!forge_in_context || owner.contains('.') || parts.next().is_some()) {
            continue;
        }
        if !FORGE_ROUTES.contains(&owner) && is_valid_slug_part(owner) && is_valid_slug_part(repo) {
            return Some(repo.strip_suffix(".git").unwrap_or(repo).to_owned());
        }
    }
    None
}

fn looks_like_source_file(token: &str) -> bool {
    let base = token.split('(').next().unwrap_or(token).trim();
    if base.contains(' ') {
        return false;
    }
    if let Some((_, ext)) = base.rsplit_once('.') {
        const CODE_EXTS: &[&str] = &[
            "rs", "ts", "tsx", "js", "jsx", "py", "go", "c", "cpp", "h", "hpp", "java", "kt",
            "toml", "json", "yaml", "yml", "md", "sql", "html", "css", "scss", "sh", "lock",
        ];
        return CODE_EXTS.iter().any(|&e| ext.eq_ignore_ascii_case(e));
    }
    false
}

fn extract_workspace_from_title(title: &str) -> Option<String> {
    let parts: Vec<&str> = title
        .split(&['—', '–', '|'][..])
        .flat_map(|chunk| chunk.split(" - "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() < 2 {
        return None;
    }

    const IGNORED_SUFFIXES: &[&str] = &[
        "visual studio code",
        "code",
        "zed",
        "cursor",
        "rustrover",
        "intellij idea",
        "clion",
        "pycharm",
        "webstorm",
        "goland",
        "mozilla firefox",
        "firefox",
        "google chrome",
        "chromium",
        "github",
        "gitlab",
        "konsole",
        "alacritty",
        "kitty",
        "wezterm",
        "terminal",
        "gnome-terminal",
        "ghostty",
        "iterm",
        "iterm2",
        "obsidian",
    ];

    for part in parts.iter().rev() {
        // Убираем суффикс пути в скобках у JetBrains IDE: "TimeTracker [~/...]" -> "TimeTracker"
        let cleaned = part.split('[').next().unwrap_or(part).trim();
        let lower = cleaned.to_ascii_lowercase();
        if lower.starts_with("commit:")
            || [": zsh", ": bash", ": fish", ": sh"]
                .iter()
                .any(|shell| lower.ends_with(shell))
        {
            continue;
        }
        let cleaned = cleaned.split(" : ").next().unwrap_or(cleaned).trim();
        if cleaned == "~" || ["zsh", "bash", "fish", "sh", "pwsh"].contains(&cleaned) {
            continue;
        }
        if cleaned.is_empty() || cleaned.contains(['/', '\\']) {
            continue;
        }

        let lower = cleaned.to_ascii_lowercase();
        if IGNORED_SUFFIXES.iter().any(|&ignored| lower == ignored) {
            continue;
        }
        // Пропускаем имена отдельных файлов с расширением (например, "main.rs", "AnalyticsOverview.tsx")
        if looks_like_source_file(cleaned) {
            continue;
        }
        return Some(cleaned.to_owned());
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_telegram_with_kde_desktop_suffix() {
        assert_eq!(
            classify_desktop(
                "org.telegram.desktop._c4422f620d2949b5c8d521e64eff3926.desktop",
                None
            ),
            ActivityCategory::Communication
        );
    }

    #[test]
    fn generic_pages_do_not_create_projects_and_repo_links_use_the_repo_name() {
        for (domain, title) in [
            ("localhost", "TimeTracker Dashboard"),
            ("stackoverflow.com", "Stack Overflow"),
            (
                "stackoverflow.com",
                "stackoverflow.com/questions/76515592/example",
            ),
            ("github.com", "Just a moment..."),
            (
                "github.com",
                "github.com/orgs/1984-Technologies/repositories",
            ),
        ] {
            assert_eq!(
                classify_domain(domain, Some(title)),
                ActivityCategory::DeepWork { project: None }
            );
        }
        assert_eq!(
            classify_domain(
                "github.com",
                Some("github.com/1984-Technologies/TimeTracker/pull/65")
            ),
            ActivityCategory::DeepWork {
                project: Some("TimeTracker".into())
            }
        );
        assert_eq!(
            classify_desktop("firefox", Some("TimeTracker Dashboard — Firefox")),
            ActivityCategory::Uncategorized
        );
    }

    #[test]
    fn extracts_project_from_ide_and_github_titles() {
        let ctx_vscode = WorkContext {
            app_id: "code".to_owned(),
            window_title: Some("timeline.rs — timetracker — Visual Studio Code".to_owned()),
            browser_domain: None,
            browser_window_id: None,
            browser_tab_id: None,
            browser_title: None,
            tab_observation: None,
            embedding_gemma_2: Default::default(),
        };
        assert_eq!(
            RuleBasedClassifier.classify(&ctx_vscode),
            ActivityCategory::DeepWork {
                project: Some("timetracker".to_owned())
            }
        );

        let ctx_rustrover = WorkContext {
            app_id: "jetbrains-rustrover".to_owned(),
            window_title: Some("TimeTracker [~/RustRoverProjects/TimeTracker] – mod.rs".to_owned()),
            browser_domain: None,
            browser_window_id: None,
            browser_tab_id: None,
            browser_title: None,
            tab_observation: None,
            embedding_gemma_2: Default::default(),
        };
        assert_eq!(
            RuleBasedClassifier.classify(&ctx_rustrover),
            ActivityCategory::DeepWork {
                project: Some("TimeTracker".to_owned())
            }
        );

        let ctx_browser_domain = WorkContext {
            app_id: "firefox".to_owned(),
            window_title: None,
            browser_domain: Some("github.com".to_owned()),
            browser_window_id: None,
            browser_tab_id: None,
            browser_title: Some("Pull requests · 1984-technologies/timetracker".to_owned()),
            tab_observation: None,
            embedding_gemma_2: Default::default(),
        };
        assert_eq!(
            RuleBasedClassifier.classify(&ctx_browser_domain),
            ActivityCategory::DeepWork {
                project: Some("timetracker".to_owned())
            }
        );

        let ctx_firefox_docs = WorkContext {
            app_id: "org.mozilla.firefox".to_owned(),
            window_title: Some("std::time::Duration - Rust — Mozilla Firefox".to_owned()),
            browser_domain: None,
            browser_window_id: None,
            browser_tab_id: None,
            browser_title: None,
            tab_observation: None,
            embedding_gemma_2: Default::default(),
        };
        assert_eq!(
            RuleBasedClassifier.classify(&ctx_firefox_docs),
            ActivityCategory::Uncategorized
        );
    }
    #[test]
    fn ignores_terminal_and_commit_dialog_titles_as_projects() {
        let ctx_konsole = WorkContext {
            app_id: "org.kde.konsole".to_owned(),
            window_title: Some("magus : zsh — Konsole".to_owned()),
            browser_domain: None,
            browser_title: None,
            browser_window_id: None,
            browser_tab_id: None,
            tab_observation: None,
            embedding_gemma_2: Default::default(),
        };
        assert_eq!(
            RuleBasedClassifier.classify(&ctx_konsole),
            ActivityCategory::DeepWork { project: None }
        );

        let ctx_commit = WorkContext {
            app_id: "jetbrains-rustrover".to_owned(),
            window_title: Some("Commit: timeline.rs".to_owned()),
            browser_domain: None,
            browser_title: None,
            browser_window_id: None,
            browser_tab_id: None,
            tab_observation: None,
            embedding_gemma_2: Default::default(),
        };
        assert_eq!(
            RuleBasedClassifier.classify(&ctx_commit),
            ActivityCategory::DeepWork { project: None }
        );

        let ctx_konsole_project = WorkContext {
            app_id: "org.kde.konsole".to_owned(),
            window_title: Some("TimeTracker : agy — Konsole".to_owned()),
            browser_domain: None,
            browser_title: None,
            browser_window_id: None,
            browser_tab_id: None,
            tab_observation: None,
            embedding_gemma_2: Default::default(),
        };
        assert_eq!(
            RuleBasedClassifier.classify(&ctx_konsole_project),
            ActivityCategory::DeepWork {
                project: Some("TimeTracker".to_owned())
            }
        );
    }
}
