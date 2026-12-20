# One image for every role: `serve`, `helper start`, `runner start`.
# Build from the repository's root: docker build -f stafet-deploy/Dockerfile -t stafet .
FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends cmake clang && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p stafet

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git && rm -rf /var/lib/apt/lists/* \
  && useradd --system --uid 10001 --home-dir /var/lib/stafet --create-home stafet
COPY --from=build /src/target/release/stafet /usr/local/bin/stafet
USER stafet
WORKDIR /var/lib/stafet
ENV STAFET_HOME=/var/lib/stafet
EXPOSE 7171
ENTRYPOINT ["stafet"]
CMD ["serve"]
