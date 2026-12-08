# syntax=docker/dockerfile:1.7
#
# ExamShield staging container: one immutable image with the Rust API binary
# and the client-rendered SvelteKit assets. Build arguments are pinned by
# digest so the same inputs produce the same image.
#
# This image is for the private staging service only. It contains no secrets,
# no production database credentials, and no local development files. The
# Turso URL/token and session/bootstrap secrets are injected at runtime from
# Secret Manager (see docs/deploy/staging-container.md).
#
# Build prerequisites:
#   - Phase F1/F2 produces an adapter-static SPA in build/index.html with
#     ssr = false. The frontend stage fails closed instead of shipping
#     adapter-node server files or unchecked assets. See the documentation.
#   - backend/Cargo.lock is the locked dependency graph; do not build with
#     floating versions.

# Bun stable is sufficient for `bun install` + `vite build`; the canary
# compile.aot feature used by the legacy Bun server is not part of this image.
ARG BUN_IMAGE=oven/bun:1.4.2-debian@sha256:4f6e31d1a54d6a3dd312daef655fc998101b5043d52e12592ac293ef04b9bc73
# Keep in lockstep with backend/rust-toolchain.toml.
ARG RUST_IMAGE=rust:1.94.1-bookworm@sha256:6ae102bdbf528294bc79ad6e1fae682f6f7c2a6e6621506ba959f9685b308a55
# Distroless cc includes glibc and CA roots, and runs as UID/GID 65532.
ARG RUNTIME_IMAGE=gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f

# ---------------------------------------------------------------------------
# Frontend: install locked dependencies and build a static SPA.
# ---------------------------------------------------------------------------
FROM ${BUN_IMAGE} AS frontend-build

WORKDIR /app

# Copy only build inputs. The repository .dockerignore also removes .env files,
# credentials, local builds, and test artifacts from the context.
COPY frontend/package.json frontend/bun.lock ./
COPY frontend/*.js frontend/*.json frontend/*.toml ./
RUN bun install --frozen-lockfile

COPY frontend/src ./src
COPY frontend/static ./static

# adapter-static writes the SPA document and hashed assets here. Keep it
# configurable because the exact output directory is part of the Phase F1/F2
# implementation, but require an index.html fallback before accepting a build.
ARG STATIC_BUILD_DIR=build
RUN bun run build

RUN set -eu; \
	if [ ! -f "${STATIC_BUILD_DIR}/index.html" ]; then \
		echo "ERROR: frontend build has no ${STATIC_BUILD_DIR}/index.html." >&2; \
		echo "SvelteKit must use @sveltejs/adapter-static with an index.html fallback and ssr = false." >&2; \
		echo "This image intentionally refuses to package legacy adapter-node output." >&2; \
		exit 1; \
	fi; \
	if [ -d "${STATIC_BUILD_DIR}/server" ]; then \
		echo "ERROR: ${STATIC_BUILD_DIR}/server exists; adapter-node output is not deployable behind the Rust static handler." >&2; \
		exit 1; \
	fi; \
	node check-static-build.js "${STATIC_BUILD_DIR}"; \
	mkdir -p /out; \
	cp -a "${STATIC_BUILD_DIR}" /out/static

# ---------------------------------------------------------------------------
# Backend: compile the Rust service in release mode against the lockfile.
# ---------------------------------------------------------------------------
FROM ${RUST_IMAGE} AS backend-build

ENV RUSTFLAGS="-C target-cpu=x86-64-v3"
WORKDIR /src

# libsql-ffi builds SQLite through cmake and bindgen, so the builder needs a
# C/C++ toolchain plus libclang even though production uses only remote Turso.
RUN apt-get update \
	&& apt-get install -y --no-install-recommends \
		ca-certificates \
		clang \
		cmake \
		libclang-dev \
		pkg-config \
	&& rm -rf /var/lib/apt/lists/*

COPY backend/Cargo.toml backend/Cargo.lock backend/rust-toolchain.toml ./

# Compile third-party dependencies once, using throwaway sources, so that a
# backend/src-only change reuses the expensive dependency layer. The real
# sources are copied afterwards and only the local crate is rebuilt.
RUN set -eu; \
	mkdir -p src/bin; \
	echo '' > src/lib.rs; \
	echo 'fn main() {}' > src/main.rs; \
	echo 'fn main() {}' > src/bin/migrate.rs; \
	echo 'fn main() {}' > src/bin/bootstrap.rs; \
	cargo build --release --locked --bin examshield-backend --bin migrate --bin bootstrap; \
	rm -rf src

COPY backend/src ./src
COPY backend/migrations ./migrations

# COPY can preserve source mtimes older than the dependency-layer artifacts,
# which makes Cargo skip rebuilding the local crate and ship the dummy
# binaries. Touch the real sources so the final build always runs.
RUN find src migrations -type f -exec touch {} + \
	&& cargo build --release --locked --bin examshield-backend --bin migrate --bin bootstrap

# ---------------------------------------------------------------------------
# Runtime: distroless, non-root, no shell, no package manager, no secrets.
# ---------------------------------------------------------------------------
FROM ${RUNTIME_IMAGE} AS runtime

WORKDIR /app

# Runtime contract used by backend/src/config.rs and backend/src/router.rs.
# STATIC_DIR must point at the same assets copied below; unknown /api/* paths
# return JSON 404 and extensionless paths fall back to index.html.
ENV PORT=8080 \
	STATIC_DIR=/app/static \
	RUST_LOG=examshield_backend=info,tower_http=info

COPY --from=backend-build --chown=65532:65532 /src/target/release/examshield-backend /app/examshield-backend
COPY --from=backend-build --chown=65532:65532 /src/target/release/migrate /app/migrate
COPY --from=backend-build --chown=65532:65532 /src/target/release/bootstrap /app/bootstrap
COPY --from=frontend-build --chown=65532:65532 /out/static /app/static

USER 65532:65532

EXPOSE 8080

ENTRYPOINT ["/app/examshield-backend"]
