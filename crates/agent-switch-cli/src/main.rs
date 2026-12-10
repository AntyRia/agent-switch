//! The `agent-switch` bin target: a thin shim over the shared CLI code
//! (see `lib.rs`). The short alias `ags` lives in `bin/ags.rs`.

fn main() {
    agent_switch_cli::run();
}
