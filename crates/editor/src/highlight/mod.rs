//! Language classification for a host-provided syntax highlighter.

use domain::model::RemotePath;

fn interpreter_language(interpreter: &str) -> Option<&'static str> {
    let name = interpreter.rsplit('/').next()?;
    match name {
        "bash" | "sh" | "dash" | "zsh" | "ksh" | "ash" => Some("bash"),
        "python" | "python2" | "python3" | "pypy" | "pypy3" => Some("python"),
        "node" | "nodejs" | "deno" | "bun" => Some("javascript"),
        "ruby" => Some("ruby"),
        "perl" => Some("perl"),
        "php" => Some("php"),
        "lua" | "luajit" => Some("lua"),
        "pwsh" | "powershell" => Some("powershell"),
        _ if name.strip_prefix("python").is_some_and(|suffix| {
            !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'.')
        }) =>
        {
            Some("python")
        }
        _ => None,
    }
}

fn shebang_language(text: &str) -> Option<&'static str> {
    let first_line = text.lines().next()?.strip_prefix("#!")?;
    let mut words = first_line.split_whitespace();
    let command = words.next()?;
    if command.rsplit('/').next() == Some("env") {
        words
            .find(|word| !word.starts_with('-') && !word.contains('='))
            .and_then(interpreter_language)
    } else {
        interpreter_language(command)
    }
}

/// Return the GPUI highlighter identifier without importing UI or language grammars.
/// Known filenames and extensions take precedence over shebangs.
pub fn detect_language(path: &RemotePath, text: &str) -> &'static str {
    let filename = path.file_name().unwrap_or_default().to_ascii_lowercase();
    match filename.as_str() {
        "dockerfile" | "containerfile" => return "dockerfile",
        "makefile" | "gnumakefile" => return "make",
        "nginx.conf" => return "nginx",
        ".bashrc" | ".bash_profile" | ".bash_login" | ".profile" | ".zshrc" | ".zshenv" => {
            return "bash";
        }
        ".gitconfig" | ".env" => return "ini",
        _ if filename.starts_with("dockerfile.") || filename.starts_with("containerfile.") => {
            return "dockerfile";
        }
        _ => {}
    }

    let extension = filename.rsplit_once('.').map(|(_, extension)| extension);
    match extension {
        Some("sh" | "bash" | "zsh" | "ksh") => "bash",
        Some("yaml" | "yml") => "yaml",
        Some("toml") => "toml",
        Some("json" | "jsonc") => "json",
        Some("rs") => "rust",
        Some("py" | "pyi" | "pyw") => "python",
        Some("js" | "mjs" | "cjs" | "jsx") => "javascript",
        Some("ts" | "mts" | "cts") => "typescript",
        Some("tsx") => "tsx",
        Some("sql") => "sql",
        Some("md" | "markdown" | "mdx") => "markdown",
        Some("html" | "htm") => "html",
        Some("css" | "scss") => "css",
        Some("go") => "go",
        Some("diff" | "patch") => "diff",
        Some("mk" | "mak") => "make",
        Some(
            "ini" | "service" | "timer" | "socket" | "target" | "mount" | "path" | "properties",
        ) => "ini",
        Some("dockerfile") => "dockerfile",
        Some("rb") => "ruby",
        Some("php") => "php",
        Some("lua") => "lua",
        Some("xml" | "svg") => "xml",
        Some("c" | "h") => "c",
        Some("cpp" | "cc" | "cxx" | "hpp") => "cpp",
        Some("ps1" | "psm1") => "powershell",
        _ => shebang_language(text).unwrap_or("text"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_extensions_special_basenames_and_shebangs() {
        for (path, text, language) in [
            ("/etc/nginx/nginx.conf", "", "nginx"),
            ("/work/Dockerfile", "", "dockerfile"),
            ("/work/Dockerfile.dev", "", "dockerfile"),
            ("/work/Makefile", "", "make"),
            ("/etc/systemd/my.service", "", "ini"),
            ("/etc/systemd/my.timer", "", "ini"),
            ("/home/abc/config.YML", "", "yaml"),
            ("/work/test.rs", "", "rust"),
            ("/work/test.jsonc", "", "json"),
            ("/work/.bashrc", "", "bash"),
            ("/usr/local/bin/task", "#!/usr/bin/env bash\n", "bash"),
            ("/usr/local/bin/task", "#!/bin/sh\n", "bash"),
            (
                "/usr/local/bin/task",
                "#!/usr/bin/env -S python3 -u\n",
                "python",
            ),
            (
                "/usr/local/bin/task",
                "#!/usr/local/bin/python3.12\n",
                "python",
            ),
            ("/work/test.unknown", "hello\n", "text"),
        ] {
            assert_eq!(
                detect_language(&RemotePath::new(path).unwrap(), text),
                language,
                "{path}"
            );
        }
    }
}
