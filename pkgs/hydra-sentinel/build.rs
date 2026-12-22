use sha2::Digest;
use std::{env, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-env-changed=HYDRA_PROTO_DIR");
    println!("cargo:rerun-if-env-changed=HYDRA_WORKSPACE_VERSION");

    let proto_dir = PathBuf::from(env::var("HYDRA_PROTO_DIR").map_err(|_| {
        "HYDRA_PROTO_DIR environment variable must point to Hydra's subprojects/proto directory"
    })?);
    let workspace_version =
        env::var("HYDRA_WORKSPACE_VERSION").unwrap_or_else(|_| "0.1.0".to_string());

    let store_proto = proto_dir.join("v1/store.proto");
    let derivation_proto = proto_dir.join("v1/store/derivation.proto");
    let nix_support_proto = proto_dir.join("v1/nix-support.proto");
    let streaming_proto = proto_dir.join("v1/streaming.proto");

    for path in [
        &store_proto,
        &derivation_proto,
        &nix_support_proto,
        &streaming_proto,
    ] {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    // Match NixOS/hydra's subprojects/crates/proto/build.rs PROTO_API_VERSION calculation exactly.
    let mut hasher = sha2::Sha256::new();
    hasher.update(std::fs::read(&streaming_proto)?);
    hasher.update(std::fs::read(&nix_support_proto)?);
    let proto_hash = hex::encode(hasher.finalize());
    let version = format!("{}-{}", workspace_version.trim(), &proto_hash[..8]);

    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    std::fs::write(
        out_dir.join("proto_version.rs"),
        format!(
            "// Generated during build - do not edit\npub const PROTO_API_VERSION: &str = \"{version}\";\n"
        ),
    )?;

    tonic_prost_build::configure()
        .build_client(true)
        .build_server(true)
        .type_attribute(
            ".runner.v1.JoinMessage",
            "#[derive(serde::Deserialize)] #[serde(default, rename_all = \"camelCase\", deny_unknown_fields)]",
        )
        .compile_protos(
            &[
                store_proto,
                derivation_proto,
                nix_support_proto,
                streaming_proto,
            ],
            &[proto_dir],
        )?;

    Ok(())
}
