fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(feature = "grpc")]
    {
        println!("cargo:rerun-if-changed=proto/pricing.proto");
        let mut prost = tonic_prost_build::Config::new();
        prost.protoc_executable(protoc_bin_vendored::protoc_bin_path()?);
        prost.enable_type_names();
        tonic_prost_build::configure()
            .file_descriptor_set_path(
                std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"))
                    .join("pricing_descriptor.bin"),
            )
            .compile_with_config(prost, &["proto/pricing.proto"], &["proto"])?;
    }
    Ok(())
}
