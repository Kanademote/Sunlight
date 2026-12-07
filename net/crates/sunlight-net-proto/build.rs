fn main() {
    println!("cargo:rerun-if-changed=protos/rendezvous.proto");
    println!("cargo:rerun-if-changed=protos/peer_handshake.proto");

    protobuf_codegen::Codegen::new()
        .pure()
        .cargo_out_dir("protos")
        .input("protos/rendezvous.proto")
        .input("protos/peer_handshake.proto")
        .include("protos")
        .customize(protobuf_codegen::Customize::default().tokio_bytes(true))
        .run_from_script();
}
