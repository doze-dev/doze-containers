//! Exec: create, start, inspect.

use super::StrSlice;

wire! {
    /// The body of `POST /containers/{id}/exec`.
    pub struct ExecCreateRequest {
        /// Attach the client to stdin.
        pub attach_stdin: bool,
        /// Attach the client to stdout.
        pub attach_stdout: bool,
        /// Attach the client to stderr.
        pub attach_stderr: bool,
        /// The terminal's `[rows, columns]` at the start.
        pub console_size: Option<[u32; 2]>,
        /// The key sequence that detaches, such as `ctrl-p,ctrl-q`.
        pub detach_keys: String,
        /// Give the process a terminal.
        pub tty: bool,
        /// `NAME=value` strings added to the container's environment.
        pub env: Vec<String>,
        /// The command to run.
        pub cmd: StrSlice,
        /// Run with every capability.
        pub privileged: bool,
        /// `user`, `uid`, `user:group` or `uid:gid`.
        pub user: String,
        /// The working directory.
        pub working_dir: String,
    }
}

wire! {
    /// The body of `POST /exec/{id}/start`.
    pub struct ExecStartRequest {
        /// Do not hijack the connection: start and answer 200 at once.
        pub detach: bool,
        /// The exec has a terminal; must agree with its create.
        pub tty: bool,
        /// The terminal's `[rows, columns]` at the start.
        pub console_size: Option<[u32; 2]>,
    }
}

wire! {
    /// The process of an exec. Its field names are lower case in Docker's JSON.
    pub struct ExecProcessConfig {
        /// Whether it has a terminal.
        #[serde(rename = "tty")]
        pub tty: bool,
        /// The program.
        #[serde(rename = "entrypoint")]
        pub entrypoint: String,
        /// Its arguments.
        #[serde(rename = "arguments")]
        pub arguments: Vec<String>,
        /// Whether it runs privileged.
        #[serde(rename = "privileged", skip_serializing_if = "Option::is_none")]
        pub privileged: Option<bool>,
        /// The user it runs as.
        #[serde(rename = "user", skip_serializing_if = "String::is_empty")]
        pub user: String,
    }
}

wire! {
    /// The answer to `GET /exec/{id}/json`. Clients poll it for `ExitCode` after the stream closes.
    pub struct ExecInspect {
        /// The exec's id.
        #[serde(rename = "ID")]
        pub id: String,
        /// Whether the process is still running.
        pub running: bool,
        /// The exit code; `null` until it has exited.
        pub exit_code: Option<i64>,
        /// The process.
        pub process_config: ExecProcessConfig,
        /// Whether stdin is open.
        pub open_stdin: bool,
        /// Whether stderr is attached.
        pub open_stderr: bool,
        /// Whether stdout is attached.
        pub open_stdout: bool,
        /// Whether the engine may forget this exec.
        pub can_remove: bool,
        /// The container it runs in.
        #[serde(rename = "ContainerID")]
        pub container_id: String,
        /// The detach keys, as bytes in a string.
        pub detach_keys: String,
        /// The process id on the host.
        pub pid: i64,
    }
}
