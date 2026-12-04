//! `cargo xtask app-bundle`: Doze.app around the desktop app's binary (docs/port/app/PLAN.md step 3.5; the Go app's
//! `build/darwin/bundle.sh`), then signed.
//!
//! ```text
//! cargo xtask app-bundle [--profile release-app] [--out DIR] [--version V] [--id ID] [--name NAME] [--no-scheme]
//!                        [--no-build] [--features F] [--cli PATH] [--containers DIR]
//! ```
//!
//! - The binary is `doze-app`, built with `--profile` (default `release-app`) unless `--no-build`; `doze` beside it is
//!   a link to it, the CLI the app runs (apps/doze-app/src/own.rs).
//! - `--cli PATH` puts that `doze` (the CLI-only binary, `release-doze`) there instead of the link, signed first and
//!   the same way, so the cask can link it onto the PATH (core PLAN.md §3.2: "Doze.app bundles the Rust `doze` and
//!   `doze-app`"; the release workflow passes it).
//! - `--containers DIR` puts the Doze Containers engine in, from an asset set `cargo xtask containers-assets --only
//!   kernel,agent,helper,daemon` built (signed there, with the same `DOZE_SIGN_ID`): app_containers.rs.
//! - `Info.plist` comes from `apps/doze-app/bundle/` (LSUIElement: a menu-bar app until a window opens; the `doze://`
//!   scheme unless `--no-scheme`); the icon is the doze mark (`apps/doze-app/assets/brand/doze.svg`) rendered by `sips`
//!   at every size `iconutil` wants.
//! - Signing: with `DOZE_SIGN_ID` (a Developer ID in the keychain) it signs with the hardened runtime and the
//!   entitlements, and with `NOTARY_KEY_PATH`, `NOTARY_KEY_ID` and `NOTARY_ISSUER_ID` it notarises and staples; with
//!   neither it signs ad hoc, which is enough to run here. CI signs only when its secrets exist.
//! - The identity is `dev.doze.app.dev` unless `--id` says otherwise (CI and a release pass `--id dev.doze.app`), so a
//!   local bundle never takes the installed app's place; `--no-scheme` also leaves the `doze://` scheme out.
//!
//! The bundle is written to `--out` (default `<target>/bundle/Doze.app`); nothing is installed anywhere.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// What to make.
struct Opts {
    profile: String,
    out: Option<PathBuf>,
    version: String,
    id: String,
    name: String,
    scheme: bool,
    build: bool,
    features: Option<String>,
    cli: Option<PathBuf>,
    containers: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        profile: "release-app".into(),
        out: None,
        version: "0.0.0".into(),
        // Not the shipped identity unless asked (`--id dev.doze.app`, as CI does): a local build launched from the target
        // folder must not take the installed app's place with Launch Services.
        id: "dev.doze.app.dev".into(),
        name: "Doze".into(),
        scheme: true,
        build: true,
        features: None,
        cli: None,
        containers: None,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--profile" => o.profile = value()?,
            "--out" => o.out = Some(PathBuf::from(value()?)),
            "--version" => {
                o.version = value()?;
                // CFBundleVersion is numbers and dots (Apple); a tag or a sha goes elsewhere.
                if !o
                    .version
                    .split('.')
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                    || o.version.split('.').count() > 3
                {
                    return Err(format!(
                        "--version {} is not one to three numbers with dots (Apple's form)",
                        o.version
                    ));
                }
            }
            "--id" => o.id = value()?,
            "--name" => o.name = value()?,
            "--no-scheme" => o.scheme = false,
            "--no-build" => o.build = false,
            "--features" => o.features = Some(value()?),
            "--cli" => o.cli = Some(PathBuf::from(value()?)),
            "--containers" => o.containers = Some(PathBuf::from(value()?)),
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(o)
}

pub(crate) fn run(args: &[String]) -> ExitCode {
    match parse(args).and_then(|o| make(&o)) {
        Ok(app) => {
            println!("app-bundle: {}", app.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("app-bundle: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Runs `cmd`, failing with what it printed when it fails.
fn sh(cmd: &mut Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!(
        "{cmd:?} failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

/// The workspace root, wherever the task is run from.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root().join("target"), PathBuf::from)
}

fn make(o: &Opts) -> Result<PathBuf, String> {
    if !cfg!(target_os = "macos") {
        return Err("Doze.app is a macOS bundle; run this on a Mac".into());
    }
    if o.build {
        sh(
            Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
                .args(["build", "-p", "doze-app", "--profile", &o.profile])
                .args(o.features.iter().flat_map(|f| ["--features", f.as_str()])),
        )?;
    }
    // Cargo's `dev` profile builds into `debug`.
    let dir = if o.profile == "dev" {
        "debug"
    } else {
        o.profile.as_str()
    };
    let bin = target_dir().join(dir).join("doze-app");
    let app = o
        .out
        .clone()
        .unwrap_or_else(|| target_dir().join("bundle"))
        .join(format!("{}.app", o.name));
    replaceable(&app)?;
    let _ = std::fs::remove_dir_all(&app);
    let (macos, res) = (app.join("Contents/MacOS"), app.join("Contents/Resources"));
    for d in [&macos, &res] {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    std::fs::copy(&bin, macos.join("doze-app")).map_err(|e| format!("{}: {e}", bin.display()))?;
    // The CLI the bundle carries: the `doze` of `--cli`, or else a link to the app, which is the whole CLI when run
    // under that name (apps/doze-app/src/own.rs). The app runs it for every doze command, never a `doze` on the PATH.
    // A link and not a copy: the binary is one, so is its size.
    match &o.cli {
        Some(cli) => {
            std::fs::copy(cli, macos.join("doze"))
                .map_err(|e| format!("{}: {e}", cli.display()))?;
        }
        None => link_cli(&macos)?,
    }
    let plist = info_plist(o, &root())?;
    write(&app.join("Contents/Info.plist"), &plist)?;
    write(&app.join("Contents/PkgInfo"), "APPL????")?;
    icon(&res.join("doze.icns"))?;
    if let Some(set) = &o.containers {
        let release = std::env::var("DOZE_SIGN_ID").is_ok_and(|id| !id.is_empty());
        crate::app_containers::add(&app, set, release)?;
    }
    sh(Command::new("plutil")
        .arg("-lint")
        .arg(app.join("Contents/Info.plist")))?;
    sign(&app)?;
    println!("app-bundle: {} B in the bundle", bytes(&app));
    Ok(app)
}

/// The bytes of every file in `dir`, links not followed: what the bundle weighs on disk before compression.
fn bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir).map_or(0, |entries| {
        entries
            .flatten()
            .map(|e| match e.file_type() {
                Ok(t) if t.is_dir() => bytes(&e.path()),
                Ok(t) if t.is_file() => e.metadata().map_or(0, |m| m.len()),
                _ => 0,
            })
            .sum()
    })
}

/// `Contents/MacOS/doze`, a relative link to `doze-app` beside it.
#[cfg(unix)]
fn link_cli(macos: &Path) -> Result<(), String> {
    let link = macos.join("doze");
    std::os::unix::fs::symlink("doze-app", &link).map_err(|e| format!("{}: {e}", link.display()))
}

#[cfg(not(unix))]
fn link_cli(_: &Path) -> Result<(), String> {
    Err("Doze.app is a macOS bundle".into())
}

/// Only a bundle this task made is replaced: one with `doze-app` inside. Any other (the Go app's Doze.app runs `doze`;
/// an app in /Applications) is refused, so `--out` can never delete the owner's installed app.
fn replaceable(app: &Path) -> Result<(), String> {
    if !app.exists() || app.join("Contents/MacOS/doze-app").is_file() {
        return Ok(());
    }
    Err(format!(
        "{} exists and is not a bundle this task made; not replacing it",
        app.display()
    ))
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// The Info.plist with the names filled in.
fn info_plist(o: &Opts, root: &Path) -> Result<String, String> {
    let dir = root.join("apps/doze-app/bundle");
    let scheme = if o.scheme {
        read(&dir.join("scheme.plist"))?
    } else {
        String::new()
    };
    Ok(read(&dir.join("Info.plist"))?
        .replace("__SCHEME__", &scheme)
        .replace("__NAME__", &o.name)
        .replace("__ID__", &o.id)
        .replace("__VERSION__", &o.version))
}

/// The doze mark as an `.icns`: `sips` renders the SVG at each size, `iconutil` packs them.
fn icon(out: &Path) -> Result<(), String> {
    let set = target_dir().join("bundle/doze.iconset");
    let _ = std::fs::remove_dir_all(&set);
    std::fs::create_dir_all(&set).map_err(|e| format!("{}: {e}", set.display()))?;
    for size in [16u32, 32, 128, 256, 512] {
        for (scale, px) in [("", size), ("@2x", size * 2)] {
            let file = set.join(format!("icon_{size}x{size}{scale}.png"));
            sh(Command::new("sips")
                .args(["-s", "format", "png", "-Z", &px.to_string()])
                .arg(root().join("apps/doze-app/assets/brand/doze.svg"))
                .arg("--out")
                .arg(&file))?;
        }
    }
    sh(Command::new("iconutil")
        .args(["-c", "icns", "-o"])
        .arg(out)
        .arg(&set))
}

/// A Developer ID with the hardened runtime when `DOZE_SIGN_ID` is set (and notarised when the notary's key is too);
/// ad hoc otherwise. Then the signature is checked.
fn sign(app: &Path) -> Result<(), String> {
    let id = std::env::var("DOZE_SIGN_ID").unwrap_or_default();
    // A second program in Contents/MacOS (the `doze` of `--cli`) is signed before the bundle: codesign refuses a
    // bundle whose nested code is unsigned, and `--deep` is not how Apple wants nested code signed.
    let cli = app.join("Contents/MacOS/doze");
    // The link to the app is not a second program: it is signed as the bundle's own executable.
    let own_file = cli.symlink_metadata().is_ok_and(|m| m.is_file());
    let targets: Vec<&Path> = if own_file {
        vec![cli.as_path(), app]
    } else {
        vec![app]
    };
    if id.is_empty() {
        for t in &targets {
            sh(Command::new("codesign")
                .args(["--force", "--sign", "-"])
                .args(ident(t, app))
                .arg(t))?;
        }
        println!("app-bundle: ad-hoc signed (set DOZE_SIGN_ID for a Developer ID)");
    } else {
        for t in &targets {
            sh(Command::new("codesign")
                .args([
                    "--force",
                    "--timestamp",
                    "--options",
                    "runtime",
                    "--entitlements",
                ])
                .arg(root().join("apps/doze-app/bundle/entitlements.plist"))
                .args(["--sign", &id])
                .args(ident(t, app))
                .arg(t))?;
        }
        println!("app-bundle: signed with {id}");
    }
    sh(Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app))?;
    // The engine's programs were signed by `containers-assets`, not here: they must be signed as the app is.
    crate::app_containers::check_signed(app)?;
    if !id.is_empty() {
        notarise(app)?;
    }
    Ok(())
}

/// The nested `doze` gets a stable identifier (`dev.doze.cli`) rather than the one codesign derives from its hash;
/// the bundle keeps its Info.plist identifier.
fn ident<'a>(target: &Path, app: &Path) -> &'a [&'a str] {
    if target == app {
        &[]
    } else {
        &["--identifier", "dev.doze.cli"]
    }
}

/// Notarises and staples, when `NOTARY_KEY_PATH`, `NOTARY_KEY_ID` and `NOTARY_ISSUER_ID` are all set.
fn notarise(app: &Path) -> Result<(), String> {
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let (key, key_id, issuer) = (
        var("NOTARY_KEY_PATH"),
        var("NOTARY_KEY_ID"),
        var("NOTARY_ISSUER_ID"),
    );
    if key.is_empty() || key_id.is_empty() || issuer.is_empty() {
        println!("app-bundle: not notarised (no NOTARY_KEY_PATH, NOTARY_KEY_ID, NOTARY_ISSUER_ID)");
        return Ok(());
    }
    let zip = app.with_extension("app.zip");
    sh(Command::new("ditto")
        .args(["-c", "-k", "--keepParent"])
        .arg(app)
        .arg(&zip))?;
    sh(Command::new("xcrun")
        .args(["notarytool", "submit"])
        .arg(&zip)
        .args([
            "--wait", "--key", &key, "--key-id", &key_id, "--issuer", &issuer,
        ]))?;
    sh(Command::new("xcrun").args(["stapler", "staple"]).arg(app))?;
    let _ = std::fs::remove_file(&zip);
    sh(Command::new("ditto")
        .args(["-c", "-k", "--keepParent"])
        .arg(app)
        .arg(&zip))?;
    println!("app-bundle: notarised and stapled; {}", zip.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{info_plist, parse, replaceable};

    #[test]
    fn an_app_this_task_did_not_make_is_never_replaced() {
        let root = std::env::temp_dir().join(format!("xtask-bundle-{}", std::process::id()));
        let go = root.join("Doze.app/Contents/MacOS");
        std::fs::create_dir_all(&go).ok();
        std::fs::write(go.join("doze"), "").ok();
        assert!(
            replaceable(&root.join("Doze.app")).is_err(),
            "the Go app's bundle"
        );
        std::fs::write(go.join("doze-app"), "").ok();
        assert!(replaceable(&root.join("Doze.app")).is_ok(), "one of ours");
        assert!(replaceable(&root.join("None.app")).is_ok(), "nothing there");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_test_bundle_takes_its_own_name_and_no_scheme() {
        let args: Vec<String> = [
            "--id",
            "dev.doze.app.test",
            "--name",
            "Doze Test",
            "--no-scheme",
            "--version",
            "1.2.3",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let o = parse(&args).unwrap_or_else(|e| unreachable!("{e}"));
        let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/.."));
        let p = info_plist(&o, root).unwrap_or_default();
        assert!(p.contains("<string>dev.doze.app.test</string>"));
        assert!(p.contains("<string>Doze Test</string>"));
        assert!(p.contains("<string>1.2.3</string>"));
        assert!(!p.contains("CFBundleURLSchemes"));
        assert!(!p.contains("__"));
        assert!(p.contains("<key>LSUIElement</key>\n  <true/>"));
    }

    #[test]
    fn the_cli_to_put_beside_the_app_is_taken_from_cli() {
        let args: Vec<String> = ["--cli", "/tmp/doze"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let o = parse(&args).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(o.cli.as_deref(), Some(std::path::Path::new("/tmp/doze")));
        let none = parse(&[]).unwrap_or_else(|e| unreachable!("{e}"));
        assert!(none.cli.is_none());
    }
}
