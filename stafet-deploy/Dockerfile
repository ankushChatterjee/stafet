# One image for every role: `serve`, `helper start`, `runner start`.
# Build from the repository's root: docker build -f stafet-deploy/Dockerfile -t stafet .
FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends cmake clang && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p stafet

# OpenBao, which `serve` runs as its credential store.
FROM debian:bookworm-slim AS store
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
COPY scripts/get-bao.sh /get-bao.sh
RUN /get-bao.sh /out

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git && rm -rf /var/lib/apt/lists/* \
  && useradd --system --uid 10001 --home-dir /var/lib/stafet --create-home stafet
COPY --from=build /src/target/release/stafet /usr/local/bin/stafet
COPY --from=store /out/bao /usr/local/bin/bao
USER stafet
WORKDIR /var/lib/stafet
ENV STAFET_HOME=/var/lib/stafet
EXPOSE 7171 7173
ENTRYPOINT ["stafet"]
CMD ["serve"]
