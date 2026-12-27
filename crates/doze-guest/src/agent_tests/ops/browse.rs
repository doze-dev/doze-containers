//! `list-dir` and `read-file`: any held container's files, running or not; a bad path refused before the runtime
//! is asked; nothing of a container the agent does not hold.

use doze_containers_proto::files::{ListDir, ReadFile};

use super::*;

fn list(c: &str, path: &str) -> Op {
    Op::ListDir(ListDir {
        container: c.to_owned(),
        path: path.to_owned(),
        most: None,
    })
}

fn read(c: &str, path: &str) -> Op {
    Op::ReadFile(ReadFile {
        container: c.to_owned(),
        path: path.to_owned(),
        offset: 7,
        length: 100,
    })
}

#[test]
fn files_are_browsed_in_a_container_prepared_running_or_exited_and_never_in_one_not_held() {
    let mut agent = Agent::new(Fake::default());
    assert_eq!(code(ask(&mut agent, list("web", "/"))), ErrorCode::NotFound);
    ask(&mut agent, prepare("web")).unwrap();
    assert!(matches!(
        ask(&mut agent, list("web", "/")),
        Ok(Answer::Files(_))
    ));
    let pid = started(ask(&mut agent, start("web", "main")));
    assert!(matches!(
        ask(&mut agent, read("web", "/etc/hosts")),
        Ok(Answer::Chunk(_))
    ));
    agent.runtime().running.remove(&pid);
    gone(&mut agent, pid, ExitStatus::Code(0)).unwrap();
    ask(&mut agent, list("web", "/etc")).unwrap();
    assert_eq!(code(ask(&mut agent, list("web", ""))), ErrorCode::Invalid);
    assert_eq!(
        code(ask(&mut agent, read("web", "a\0b"))),
        ErrorCode::Invalid
    );
    assert_eq!(
        calls(&mut agent, "ops_"),
        [
            "ops_list web stopped /".to_owned(),
            format!("ops_read web {pid} /etc/hosts 7 100"),
            "ops_list web stopped /etc".to_owned(),
        ]
    );
}
