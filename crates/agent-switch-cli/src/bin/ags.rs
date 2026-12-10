//! The `ags` bin target: the same CLI under a short alias. argv[0] is what
//! the runtime reports ("ags"), so help, version and every hint speak the
//! user's name.

fn main() {
    agent_switch_cli::run();
}
