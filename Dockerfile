FROM oven/bun:1.4.2-debian AS build

WORKDIR /app

RUN apt-get update \
	&& apt-get install -y --no-install-recommends python3 make g++ ca-certificates \
	&& rm -rf /var/lib/apt/lists/*

COPY package.json bun.lock ./
RUN bun install --frozen-lockfile

COPY . .
RUN bun run build:binary
RUN mkdir -p /app/runtime-tmp && touch /app/runtime-tmp/.keep

FROM gcr.io/distroless/cc-debian12:nonroot AS runtime

WORKDIR /app

ENV NODE_ENV=production
ENV PORT=8080
ENV HOST=0.0.0.0
ENV DATA_DIR=/tmp/data

COPY --from=build --chown=nonroot:nonroot /app/examshield /app/examshield
COPY --from=build --chown=nonroot:nonroot /app/runtime-tmp/ /tmp/

USER nonroot:nonroot

EXPOSE 8080

ENTRYPOINT ["./examshield"]
