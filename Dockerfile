# Ouroboros Studio: engine + web UI. Audio goes through the host's PipeWire
# (its JACK interface), so latency is the same as a native app.

FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
      libjack-jackd2-dev liblilv-dev libasound2-dev libopus-dev pkg-config \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock README.md ./
COPY src src
COPY web web
COPY pedals pedals
COPY asio asio
# The rest of the workspace (the plugin isn't built here, but Cargo reads it)
COPY plugin plugin
COPY vocalbooth vocalbooth
COPY sampler sampler
COPY xtask xtask
COPY patches patches
COPY .cargo .cargo
RUN cargo build --release --locked -p ouroboros-studio && strip target/release/ouroboros-studio

FROM debian:bookworm-slim
# pipewire-jack provides a libjack that talks to the host's PipeWire socket
RUN apt-get update && apt-get install -y --no-install-recommends \
      pipewire-jack libpipewire-0.3-0 liblilv-0-0 libasound2 libopus0 ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/ouroboros-studio /usr/local/bin/ouroboros-studio
ENV LD_LIBRARY_PATH=/usr/lib/x86_64-linux-gnu/pipewire-0.3/jack \
    OUROBOROS_STUDIO_HOME=/data \
    LV2_PATH=/data/lv2:/usr/lib/lv2:/host-lv2
VOLUME /data
EXPOSE 7878
ENTRYPOINT ["ouroboros-studio"]
