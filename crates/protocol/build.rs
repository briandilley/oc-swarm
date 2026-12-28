fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto");
    let files = protox::compile(
        [
            "swarm/v1/worker.proto",
            "swarm/v1/sandbox.proto",
            "swarm/v1/logins.proto",
            "swarm/v1/terminal.proto",
            "swarm/v1/ports.proto",
        ],
        ["proto"],
    )?;
    prost_build::Config::new().compile_fds(files)?;
    Ok(())
}
