# Build environment for portable releases: the Steam Runtime "sniper" SDK
# (Debian 11, glibc 2.31) with Rust for x86_64 and i686.
FROM registry.gitlab.steamos.cloud/steamrt/sniper/sdk:latest
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal \
        --default-toolchain 1.100.0 --target i686-unknown-linux-gnu -c clippy \
    && chmod -R a+rX /opt/rustup /opt/cargo
