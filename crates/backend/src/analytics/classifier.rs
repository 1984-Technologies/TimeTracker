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
        if let Some(domain) = &context.browser_domain {
            return classify_domain(domain, context.browser_title.as_deref());
        }

        let effective_title = context
            .browser_title
            .as_deref()
            .or(context.window_title.as_deref());

        classify_desktop(&context.app_id, effective_title)
    }
}

fn classify_domain(domain: &str, title: Option<&str>) -> ActivityCategory {
    let d = domain.to_ascii_lowercase();

    const DEEP_WORK_DOMAINS: &[&str] = &[
        "github.com",
        "gitlab.com",
        "bitbucket.org",
        "linear.app",
        "jira",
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

    if DEEP_WORK_DOMAINS.iter().any(|item| d.contains(item)) {
        let project = title.and_then(extract_project_from_title);
        return ActivityCategory::DeepWork { project };
    }

    if COMMUNICATION_DOMAINS.iter().any(|item| d.contains(item)) {
        return ActivityCategory::Communication;
    }

    if DISTRACTION_DOMAINS.iter().any(|item| d.contains(item)) {
        return ActivityCategory::Distraction;
    }

    ActivityCategory::Uncategorized
}

fn classify_desktop(app_id: &str, title: Option<&str>) -> ActivityCategory {
    let app = app_id.to_ascii_lowercase();

    const IDE_AND_TOOLS: &[&str] = &[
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
    ];

    const MEDIA_AND_GAMES: &[&str] = &["steam", "vlc", "mpv", "spotify", "lutris"];

    if IDE_AND_TOOLS.iter().any(|item| app.contains(item)) {
        let project = title.and_then(extract_project_from_title);
        return ActivityCategory::DeepWork { project };
    }

    if MESSENGERS_AND_CALLS.iter().any(|item| app.contains(item)) {
        return ActivityCategory::Communication;
    }

    if MEDIA_AND_GAMES.iter().any(|item| app.contains(item)) {
        return ActivityCategory::Distraction;
    }

    // Если активен браузер без расширения — классифицируем по заголовку окна ОС
    if let Some(win_title) = title {
        let t = win_title.to_ascii_lowercase();

        const BROWSER_DEEP_WORK_KEYWORDS: &[&str] = &[
            "github",
            "gitlab",
            "bitbucket",
            "docs.rs",
            "crates.io",
            "stackoverflow",
            "stack overflow",
            "developer.mozilla.org",
            "mdn",
            "jira",
            "linear",
            "notion",
            "figma",
            "localhost",
            "127.0.0.1",
            "rust",
            "axum",
            "sqlx",
            "tokio",
            "tauri",
            "timetracker",
            "gemini",
            "chatgpt",
            "claude",
            "deepseek",
            "perplexity",
            "google docs",
            "google sheets",
            "google trang tính",
            "google таблицы",
            "google документы",
            "overleaf",
            "wikipedia",
            "arxiv",
            "habr",
        ];

        const BROWSER_DISTRACTION_KEYWORDS: &[&str] = &[
            "youtube",
            "twitch",
            "reddit",
            "vk.com",
            "вконтакте",
            "instagram",
            "tiktok",
            "netflix",
            "pikabu",
        ];

        const BROWSER_COMM_KEYWORDS: &[&str] = &[
            "telegram",
            "slack",
            "discord",
            "gmail",
            "outlook",
            "google meet",
            "zoom",
            "teams",
        ];

        if BROWSER_DEEP_WORK_KEYWORDS.iter().any(|kw| t.contains(kw)) {
            let project = extract_repo_from_title(win_title).or_else(|| {
                if t.contains("timetracker") {
                    Some("TimeTracker".to_owned())
                } else {
                    None
                }
            });
            return ActivityCategory::DeepWork { project };
        }

        if BROWSER_DISTRACTION_KEYWORDS.iter().any(|kw| t.contains(kw)) {
            return ActivityCategory::Distraction;
        }
        if BROWSER_COMM_KEYWORDS.iter().any(|kw| t.contains(kw)) {
            return ActivityCategory::Communication;
        }
    }

    ActivityCategory::Uncategorized
}

fn is_valid_slug_part(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

fn extract_repo_from_title(title: &str) -> Option<String> {
    for token in title.split_whitespace() {
        if token.starts_with('/')
            || token.starts_with('~')
            || token.starts_with("[~")
            || token.starts_with("[/")
        {
            continue;
        }
        if let Some((org, repo)) = token.split_once('/') {
            let repo_clean = repo
                .trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_' && c != '.');
            if is_valid_slug_part(org) && is_valid_slug_part(repo_clean) {
                return Some(repo_clean.to_owned());
            }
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

/// Пытается извлечь имя проекта из заголовка IDE или репозитория:
/// "timeline.rs — timetracker — Visual Studio Code" -> Some("timetracker")
/// "TimeTracker [~/RustRoverProjects/TimeTracker] – mod.rs" -> Some("TimeTracker")
/// "1984-technologies/timetracker: Time tracker" -> Some("timetracker")
fn extract_project_from_title(title: &str) -> Option<String> {
    if let Some(repo) = extract_repo_from_title(title) {
        return Some(repo);
    }

    let parts: Vec<&str> = title
        .split(&['—', '–', '|'][..])
        .flat_map(|chunk| chunk.split(" - "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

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

    const IGNORED_SHELLS: &[&str] = &["zsh", "bash", "fish", "sh", "pwsh"];

    for part in parts.iter().rev() {
        // Убираем суффикс пути в скобках у JetBrains IDE: "TimeTracker [~/...]" -> "TimeTracker"
        let cleaned = part.split('[').next().unwrap_or(part).trim();
        if cleaned.is_empty() {
            continue;
        }

        let lower = cleaned.to_ascii_lowercase();
        if lower.starts_with("commit:")
            || lower.ends_with(": zsh")
            || lower.ends_with(": bash")
            || lower.ends_with(": fish")
            || lower.ends_with(": sh")
        {
            continue;
        }

        // Формат Konsole "<dir> : <process>", например "TimeTracker : agy" -> "TimeTracker"
        let cleaned = cleaned.split(" : ").next().unwrap_or(cleaned).trim();
        if cleaned.is_empty() || cleaned == "~" {
            continue;
        }

        let lower = cleaned.to_ascii_lowercase();
        if IGNORED_SUFFIXES.iter().any(|&ignored| lower == ignored) {
            continue;
        }
        if IGNORED_SHELLS.iter().any(|&shell| lower == shell) {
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
    fn extracts_project_from_ide_and_github_titles() {
        let ctx_vscode = WorkContext {
            app_id: "code".to_owned(),
            window_title: Some("timeline.rs — timetracker — Visual Studio Code".to_owned()),
            browser_domain: None,
            browser_title: None,
            browser_window_id: None,
            browser_tab_id: None,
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
            browser_title: None,
            browser_window_id: None,
            browser_tab_id: None,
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
            browser_title: Some("Pull requests · 1984-technologies/timetracker".to_owned()),
            browser_window_id: None,
            browser_tab_id: None,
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
            browser_title: None,
            browser_window_id: None,
            browser_tab_id: None,
        };
        assert_eq!(
            RuleBasedClassifier.classify(&ctx_firefox_docs),
            ActivityCategory::DeepWork { project: None }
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
        };
        assert_eq!(
            RuleBasedClassifier.classify(&ctx_konsole_project),
            ActivityCategory::DeepWork {
                project: Some("TimeTracker".to_owned())
            }
        );
    }
}
