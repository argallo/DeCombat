//! `dc-dserver`: the DeCombat dedicated game server process (slice 1). Spawned by the lobby with pipes
//! (`DSERVER_PIPE.md`); see the library docs for what it does.

fn main() {
    // the DC_* layer (and DC_CONFIG) applies: the lobby's environment, e.g. the launcher's
    // DC_ROOM__BLAST_DAMAGE_SCALE, reaches the spawned dserver (DSV-168; plain `parse` dropped it)
    let env: Vec<(String, String)> = std::env::vars().collect();
    match dc_dserver::cli::parse_with_env(std::env::args().skip(1), &env) {
        Ok(mut args) => {
            // DSV-763: a room started without `-seed` salts its script draws with its start time and port
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            args.server.game.script_salt =
                dc_dserver::cli::room_salt(args.seed_given, args.port, nanos);
            std::process::exit(dc_dserver::runner::run(args))
        }
        Err(e) => {
            println!("dc-dserver: error: {e}");
            println!("{}", dc_dserver::cli::USAGE);
            println!("{}", dc_dserver::pipe::END_LINE);
            std::process::exit(64);
        }
    }
}
