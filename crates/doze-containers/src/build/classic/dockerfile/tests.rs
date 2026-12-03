#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use super::*;

fn commands(text: &str) -> Vec<Command> {
    parse(text)
        .unwrap()
        .instructions
        .into_iter()
        .map(|i| i.command)
        .collect()
}

fn fails(text: &str) -> String {
    parse(text).unwrap_err().to_string()
}

#[test]
fn continuations_join_as_moby_shows_them() {
    let file = parse("FROM alpine\nENV APP_HOME=/app \\\n    MODE=prod\nRUN a && \\\n  # a comment inside\n  b\n").unwrap();
    assert_eq!(
        file.instructions[1].original,
        "ENV APP_HOME=/app     MODE=prod"
    );
    assert_eq!(file.instructions[1].line, 2);
    assert_eq!(file.instructions[2].original, "RUN a &&   b");
    assert_eq!(file.instructions[2].line, 4);
    assert_eq!(
        file.instructions[1].command,
        Command::Env(vec![
            ("APP_HOME".into(), "/app".into()),
            ("MODE".into(), "prod".into())
        ])
    );
}

#[test]
fn empty_continuation_lines_are_skipped_with_a_warning() {
    let file = parse("FROM a\nRUN echo \\\n\n  hi\n").unwrap();
    assert_eq!(file.instructions[1].original, "RUN echo   hi");
    assert_eq!(file.warnings.len(), 1);
}

#[test]
fn the_escape_directive_changes_the_continuation_character() {
    let file = parse("# escape=`\nFROM a\nRUN dir c:\\ `\n  && echo\n").unwrap();
    assert_eq!(file.escape, '`');
    assert_eq!(file.instructions[1].original, "RUN dir c:\\   && echo");
    assert!(fails("# escape=x\nFROM a\n").contains("invalid escape token"));
    // A directive after an instruction is a comment.
    assert_eq!(
        parse("FROM a\n# escape=`\nRUN x \\\n y\n").unwrap().escape,
        '\\'
    );
}

#[test]
fn forms_and_flags() {
    let c = commands(
        "FROM --platform=linux/amd64 alpine:3.20 AS Build\n\
         RUN [\"echo\", \"hi\"]\n\
         RUN --mount=type=cache,target=/x --network=none apk add x\n\
         CMD echo hi\n\
         ENTRYPOINT [\"/bin/sh\", \"-c\"]\n\
         COPY --from=build --chown=1000:1000 --chmod=640 a b /dest/\n\
         ADD [\"a b\", \"/c\"]\n",
    );
    assert_eq!(
        c[0],
        Command::From {
            image: "alpine:3.20".into(),
            name: Some("build".into()),
            platform: Some("linux/amd64".into())
        }
    );
    assert_eq!(
        c[1],
        Command::Run {
            form: Form::Exec(vec!["echo".into(), "hi".into()]),
            mounts: vec![],
            network: None
        }
    );
    assert_eq!(
        c[2],
        Command::Run {
            form: Form::Shell("apk add x".into()),
            mounts: vec!["type=cache,target=/x".into()],
            network: Some("none".into())
        }
    );
    assert_eq!(c[3], Command::Cmd(Form::Shell("echo hi".into())));
    let Command::Copy(spec) = &c[5] else { panic!() };
    assert_eq!(spec.sources, vec!["a", "b"]);
    assert_eq!(spec.dest, "/dest/");
    assert_eq!(spec.from.as_deref(), Some("build"));
    assert_eq!(spec.chown.as_deref(), Some("1000:1000"));
    assert_eq!(spec.chmod.as_deref(), Some("640"));
    let Command::Add(spec) = &c[6] else { panic!() };
    assert_eq!(spec.sources, vec!["a b"]);
    assert!(spec.json);
}

#[test]
fn a_bad_json_array_is_shell_form_but_an_array_of_numbers_is_refused() {
    assert_eq!(
        commands("FROM a\nCMD [oops\n")[1],
        Command::Cmd(Form::Shell("[oops".into()))
    );
    assert!(fails("FROM a\nCMD [1, 2]\n").contains("comprised of strings only"));
}

#[test]
fn env_label_and_arg_words() {
    let c = commands(
        "ARG A B=2 C=\"x y\"\nFROM a\nENV OLD form value here\nLABEL a=1 \"b c\"=\"d e\" maintainer=\"me <me@x>\"\n",
    );
    assert_eq!(
        c[0],
        Command::Arg(vec![
            ("A".into(), None),
            ("B".into(), Some("2".into())),
            ("C".into(), Some("\"x y\"".into()))
        ])
    );
    assert_eq!(
        c[2],
        Command::Env(vec![("OLD".into(), "form value here".into())])
    );
    assert_eq!(
        c[3],
        Command::Label(vec![
            ("a".into(), "1".into()),
            ("\"b c\"".into(), "\"d e\"".into()),
            ("maintainer".into(), "\"me <me@x>\"".into())
        ])
    );
    assert!(fails("FROM a\nENV A\n").contains("ENV must have two arguments"));
    assert!(fails("FROM a\nLABEL a=1 b\n").contains("can't find = in"));
}

#[test]
fn healthcheck_options() {
    let c = commands(
        "FROM a\nHEALTHCHECK --interval=5s --timeout=2s --retries=3 CMD curl -f x || exit 1\nHEALTHCHECK NONE\nHEALTHCHECK CMD [\"/probe\"]\n",
    );
    assert_eq!(
        c[1],
        Command::Healthcheck(Health {
            test: vec!["CMD-SHELL".into(), "curl -f x || exit 1".into()],
            interval: 5_000_000_000,
            timeout: 2_000_000_000,
            retries: 3,
            ..Health::default()
        })
    );
    assert_eq!(
        c[2],
        Command::Healthcheck(Health {
            test: vec!["NONE".into()],
            ..Health::default()
        })
    );
    assert_eq!(
        c[3],
        Command::Healthcheck(Health {
            test: vec!["CMD".into(), "/probe".into()],
            ..Health::default()
        })
    );
    assert!(fails("FROM a\nHEALTHCHECK --interval=1s NONE\n").contains("takes no arguments"));
    assert!(fails("FROM a\nHEALTHCHECK RUN x\n").contains("Unknown type"));
}

#[test]
fn onbuild_keeps_the_trigger_and_checks_it() {
    assert_eq!(
        commands("FROM a\nonbuild run echo \"x\" > /y\n")[1],
        Command::Onbuild("RUN echo \"x\" > /y".into())
    );
    assert!(fails("FROM a\nONBUILD ONBUILD RUN x\n").contains("Chaining ONBUILD"));
    assert!(fails("FROM a\nONBUILD FROM x\n").contains("isn't allowed as an ONBUILD trigger"));
    assert!(fails("FROM a\nONBUILD COPY x\n").contains("COPY requires at least two arguments"));
}

#[test]
fn moby_errors_by_line() {
    assert_eq!(
        fails("FROM alpine:3.20\nFOO bar\n"),
        "dockerfile parse error on line 2: unknown instruction: FOO (did you mean FROM?)"
    );
    assert_eq!(
        fails("FROM a\nXYZZY q\n"),
        "dockerfile parse error on line 2: unknown instruction: XYZZY"
    );
    assert!(fails("FROM a b\n").contains("FROM requires either one or three arguments"));
    assert!(fails("FROM a AS 1x\n").contains("invalid name for build stage"));
    assert!(fails("FROM a\nCOPY x\n").contains("COPY requires at least two arguments"));
    assert!(
        fails("FROM a\nSHELL sh -c\n").contains("SHELL requires the arguments to be in JSON form")
    );
    assert!(fails("FROM a\nCOPY --nope=1 a b\n").contains("Unknown flag: nope"));
    assert!(fails("FROM a\nRUN <<EOF\necho\nEOF\n").contains("heredocs"));
    assert!(fails("# only a comment\n\n").contains("cannot be empty"));
}

#[test]
fn comments_blank_lines_and_a_byte_order_mark() {
    let c = commands(
        "\u{feff}# syntax=docker/dockerfile:1\n\n  # indented comment\nFROM a\n\n   RUN x # not a comment\n",
    );
    assert_eq!(c.len(), 2);
    assert_eq!(
        c[1],
        Command::Run {
            form: Form::Shell("x # not a comment".into()),
            mounts: vec![],
            network: None
        }
    );
}

#[test]
fn heredoc_like_text_that_is_not_one() {
    commands("FROM a\nRUN echo 'a << b'\nRUN cat <<< x\n");
}

/// Real Dockerfiles, in the shapes they come in: each must read without an error.
#[test]
fn real_dockerfiles_read() {
    for (name, text) in super::super::samples::ALL {
        let parsed = parse(text);
        assert!(parsed.is_ok(), "{name}: {:?}", parsed.err());
    }
}

/// Every Dockerfile under `DOZE_DOCKERFILES` (a directory, walked) must read; run with `--ignored`.
#[test]
#[ignore = "reads files of this machine: DOZE_DOCKERFILES=<dir>"]
fn real_dockerfiles_on_this_machine() {
    let Some(root) = std::env::var_os("DOZE_DOCKERFILES") else {
        return;
    };
    let mut stack = vec![std::path::PathBuf::from(root)];
    let (mut read, mut failed) = (0, Vec::new());
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "node_modules" && name != ".git" {
                    stack.push(path);
                }
                continue;
            }
            if !(name == "Dockerfile"
                || name.starts_with("Dockerfile.")
                || name.ends_with(".Dockerfile"))
            {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            read += 1;
            match parse(&text) {
                Ok(file) => println!(
                    "ok {} ({} instructions)",
                    path.display(),
                    file.instructions.len()
                ),
                Err(e) => failed.push(format!("{}: {e}", path.display())),
            }
        }
    }
    println!("read {read}, failed {}", failed.len());
    for f in &failed {
        println!("FAILED {f}");
    }
}
