# Stage 1: Compile Rust -> WebAssembly on Fly's Remote Builder
FROM rust:slim-bookworm AS builder

RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    python3 \
    curl \
    binaryen \
    && rm -rf /var/lib/apt/lists/*

# Install pinned Rust nightly toolchain, wasm32 target, rust-src (for -Z build-std), and wasm-bindgen CLI
RUN rustup toolchain install nightly-2026-10-14 \
    --target wasm32-unknown-unknown \
    --component rust-src && \
    cargo install wasm-bindgen-cli

# Download official Minecraft 26.3 manifest & client.jar into /root/.minecraft
RUN python3 -c "import json, os, urllib.request; \
    os.makedirs('/root/.minecraft/versions/26.3', exist_ok=True); \
    m_url = 'https://piston-meta.mojang.com/mc/game/version_manifest_v2.json'; \
    manifest = json.loads(urllib.request.urlopen(m_url).read()); \
    v_url = next(v['url'] for v in manifest['versions'] if v['id'] == '26.3'); \
    v_raw = urllib.request.urlopen(v_url).read(); \
    open('/root/.minecraft/versions/26.3/26.3.json', 'wb').write(v_raw); \
    c_url = json.loads(v_raw)['downloads']['client']['url']; \
    urllib.request.urlretrieve(c_url, '/root/.minecraft/versions/26.3/26.3.jar')"

WORKDIR /app
COPY . .

# Run the Horizon Web build script
RUN chmod +x web/build.sh && ./web/build.sh

# Stage 2: Serve static files via lightweight Caddy server
FROM caddy:2-alpine

COPY Caddyfile /etc/caddy/Caddyfile
COPY --from=builder /app/web /srv

# Remove build scripts/readmes from the public web root
RUN rm -f /srv/build.sh /srv/serve.py /srv/README.md

EXPOSE 8080
