include!(concat!(env!("OUT_DIR"), "/proto_version.rs"));

#[allow(clippy::all, clippy::pedantic)]
pub mod nix {
    pub mod store {
        pub mod v1 {
            tonic::include_proto!("nix.store.v1");
        }

        pub mod derivation {
            pub mod v1 {
                tonic::include_proto!("nix.store.derivation.v1");
            }
        }
    }
}

#[allow(clippy::all, clippy::pedantic)]
pub mod runner {
    pub mod v1 {
        tonic::include_proto!("runner.v1");
    }
}

pub use runner::v1::*;
