//! The themes of the user's folder, through the command.

use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn themes_of_the_folders() {
    let dir = std::env::temp_dir().join(format!("asciidocrs-cli-themes-{}", std::process::id()));
    let user = dir.join("asciidocrs/themes");
    let project = dir.join("project");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    // as VS Code writes one: comments, a trailing comma, no name
    let theme = |background: &str| {
        format!(
            "{{\n\t\"type\": \"dark\",\n\t\"colors\": {{\n\t\t\"editor.background\": \"{background}\",\n\t\t\
             //\"editor.foreground\": \"#bbbbbb\"\n\t}},\n\t\"tokenColors\": [],\n}}"
        )
    };
    std::fs::write(user.join("My Theme.json"), theme("#123456")).unwrap();
    std::fs::write(user.join("nord.json"), theme("#234567")).unwrap();
    std::fs::write(project.join("my-theme.json"), theme("#345678")).unwrap();
    let run = |arguments: &[&str]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_asciidocrs"))
            .args(arguments)
            .env("XDG_CONFIG_HOME", &dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let source = b"[,ruby]\n----\nputs 1\n----\n";
        let _ = child.stdin.take().unwrap().write_all(source);
        let output = child.wait_with_output().unwrap();
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let convert = |theme: &str, more: &[&str]| {
        let theme = format!("shiki-theme={theme}");
        let mut arguments = vec!["-e", "-a", "source-highlighter=shiki", "-a", &theme];
        arguments.extend(more);
        arguments.push("-");
        run(&arguments)
    };
    let themesdir = format!("shiki-themesdir={}", project.display());

    let (html, messages) = convert("my-theme", &[]);
    assert!(
        html.contains("background-color:#123456;color:#BBBBBB"),
        "{html}{messages}"
    );
    // it goes before a built-in one, and the project's before the user's
    assert!(convert("nord", &[]).0.contains("background-color:#234567"));
    assert!(
        convert("My Theme", &["-a", &themesdir])
            .0
            .contains("background-color:#345678")
    );
    let (html, messages) = convert("nothing", &[]);
    assert!(html.contains("background-color:#FFFFFF"), "{html}");
    assert!(messages.contains("unknown theme: nothing"), "{messages}");

    let (list, _) = run(&["--list-shiki-themes", "-a", &themesdir]);
    assert!(list.contains("  tokyo-night "), "{list}");
    assert_eq!(list.matches("  my-theme ").count(), 2, "{list}");
    std::fs::remove_dir_all(&dir).unwrap();
}
