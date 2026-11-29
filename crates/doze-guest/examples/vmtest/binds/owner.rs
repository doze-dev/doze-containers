//! Who owns what through a bind, and what chown and chmod do.

use std::os::unix::fs::MetadataExt;

use super::Rig;
use crate::scenarios::Tally;

pub(crate) fn ownership(rig: &mut Rig, t: &mut Tally) {
    println!("ownership and permissions");
    let tree = rig.fresh("owner");
    std::fs::write(tree.join("mac-644"), "x").unwrap();
    std::fs::write(tree.join("mac-600"), "secret\n").unwrap();
    std::fs::set_permissions(
        tree.join("mac-600"),
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )
    .unwrap();
    std::fs::create_dir(tree.join("mac-dir")).unwrap();
    let mount = rig.bound(&tree, "/o", false);
    let script = "cd /o; adduser -D -u 1000 app 2>/dev/null; echo as-root; stat -c '%n %u:%g %a' mac-644 mac-600 mac-dir; touch by-root; mkdir dir-by-root; chown 1234:5678 by-root; echo chown=$?; stat -c '%n %u:%g %a' by-root; chmod 4755 by-root; stat -c '%n %a' by-root; chmod 640 by-root; echo at-once; su app -c 'stat -c \"%n %u:%g\" mac-644'; sleep 1.5; echo as-app; su app -c 'stat -c \"%n %u:%g %a\" mac-644 mac-600 by-root; cat mac-600; touch by-app; echo x >> by-root; echo write-root-file=$?; chown 1000:1000 by-app; echo chown-own=$?; chown 0:0 by-app; echo chown-away=$?; chmod 000 by-app; cat by-app; echo read-000=$?'; sleep 1.5; echo root-again; stat -c '%n %u:%g %a' mac-644 by-app";
    let (_, out, err) = rig.sh(script, vec![mount]);
    println!("{out}{err}");
    let on_mac = |name: &str| {
        let meta = std::fs::metadata(tree.join(name)).unwrap();
        format!(
            "{name} {}:{} {:o}",
            meta.uid(),
            meta.gid(),
            meta.mode() & 0o7777
        )
    };
    let mine = rig.dir.metadata().unwrap().uid();
    for name in ["by-root", "dir-by-root", "by-app"] {
        println!("    on the Mac: {}", on_mac(name));
    }
    t.check(
        "every file shows as owned by whoever asks first, for about a second: root sees 0:0, uid 1000 sees 1000:1000, and uid 1000 at once after root sees root's answer",
        out.contains("as-root\nmac-644 0:0 644\nmac-600 0:0 600\nmac-dir 0:0 755")
            && out.contains("at-once\nmac-644 0:0\n")
            && out.contains("as-app\nmac-644 1000:1000 644\nmac-600 1000:1000 600")
            && out.contains("root-again\nmac-644 0:0 644"),
        &out,
    );
    t.check(
        "files made by root, or by any user, in a container are the Mac user's on the Mac",
        ["by-root", "dir-by-root", "by-app"]
            .iter()
            .all(|name| std::fs::metadata(tree.join(name)).unwrap().uid() == mine),
        (),
    );
    t.check(
        "chown says yes and changes nothing; chmod changes the Mac's mode but not setuid",
        out.contains("chown=0")
            && out.contains("chown-own=0")
            && out.contains("chown-away=1")
            && out.contains("by-root 0:0 644")
            && out.contains("by-root 755")
            && on_mac("by-root").ends_with(" 640"),
        (&out, on_mac("by-root")),
    );
    t.check(
        "the Mac's permission bits are checked against the Mac user, not the container's user: uid 1000 reads root's 600 file and writes root's 640 file",
        out.contains("secret\n") && out.contains("write-root-file=0"),
        &out,
    );
}
