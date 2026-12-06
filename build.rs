//! Turns `proto/invoice.proto` into Rust code at build time.
//! `protox` is a Protobuf compiler written in Rust, so no `protoc` has to be installed.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto/invoice.proto");
    let descriptors = protox::compile(["proto/invoice.proto"], ["proto"])?;
    tonic_prost_build::configure().compile_fds(descriptors)?;
    Ok(())
}
