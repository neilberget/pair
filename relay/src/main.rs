use pair_relay::Relay;
use std::{env, path::Path, sync::atomic::AtomicBool};

fn main() -> std::io::Result<()> {
    let args: Vec<_> = env::args_os().collect();
    let [_, dir] = args.as_slice() else {
        return Err(std::io::Error::other(
            "usage: pair-relay NEW_PRIVATE_DIRECTORY",
        ));
    };
    let relay = Relay::bind(Path::new(dir))?;
    relay.run(&AtomicBool::new(false), std::io::stdout())
}
