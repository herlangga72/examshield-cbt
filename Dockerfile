# Bun compile.aot and compile.trim are canary-only in the 1.4.x line.
# Pin the canary digest so CI/CD builds are reproducible. Override BUN_IMAGE
# to test a newer canary before updating this digest.
ARG BUN_IMAGE=oven/bun:canary@sha256:2d64ae2d0789e0db8f6cbaac3c6197e81fa9fae1aa741ff6c291277e127f495e
FROM ${BUN_IMAGE} AS build

WORKDIR /app

RUN apt-get update \
	&& apt-get install -y --no-install-recommends python3 make g++ ca-certificates \
	&& rm -rf /var/lib/apt/lists/*

COPY package.json bun.lock ./
RUN bun install --frozen-lockfile

COPY . .
RUN bun run build
RUN bun scripts/build-aot-binary.mjs
RUN mkdir -p /app/runtime-tmp && chmod 1777 /app/runtime-tmp && touch /app/runtime-tmp/.keep
RUN printf 'root:x:0:0:root:/root:/sbin/nologin\nnonroot:x:65532:65532:nonroot:/home/nonroot:/sbin/nologin\n' > /app/passwd
RUN printf 'root:x:0:\nnonroot:x:65532:\n' > /app/group

# Scratch keeps the image small. The copied libraries are the runtime set
# reported by ldd for the compiled Bun binary plus NSS/DNS and CA roots.
FROM scratch AS runtime

WORKDIR /app

ENV NODE_ENV=production
ENV PORT=8080
ENV HOST=0.0.0.0
ENV DATA_DIR=/tmp/data
ENV HOME=/tmp

COPY --from=build --chown=65532:65532 /app/examshield /app/examshield
COPY --from=build --chown=65532:65532 /app/runtime-tmp/ /tmp/
COPY --from=build /app/passwd /etc/passwd
COPY --from=build /app/group /etc/group
COPY --from=build /lib64/ld-linux-x86-64.so.2 /lib64/ld-linux-x86-64.so.2
COPY --from=build /lib/x86_64-linux-gnu/libc.so.6 /lib/x86_64-linux-gnu/libc.so.6
COPY --from=build /lib/x86_64-linux-gnu/libpthread.so.0 /lib/x86_64-linux-gnu/libpthread.so.0
COPY --from=build /lib/x86_64-linux-gnu/libdl.so.2 /lib/x86_64-linux-gnu/libdl.so.2
COPY --from=build /lib/x86_64-linux-gnu/libm.so.6 /lib/x86_64-linux-gnu/libm.so.6
COPY --from=build /lib/x86_64-linux-gnu/libnss_compat.so.2 /lib/x86_64-linux-gnu/libnss_compat.so.2
COPY --from=build /lib/x86_64-linux-gnu/libnss_dns.so.2 /lib/x86_64-linux-gnu/libnss_dns.so.2
COPY --from=build /lib/x86_64-linux-gnu/libnss_files.so.2 /lib/x86_64-linux-gnu/libnss_files.so.2
COPY --from=build /lib/x86_64-linux-gnu/libresolv.so.2 /lib/x86_64-linux-gnu/libresolv.so.2
COPY --from=build /etc/nsswitch.conf /etc/nsswitch.conf
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt

USER 65532:65532

EXPOSE 8080

ENTRYPOINT ["./examshield"]
