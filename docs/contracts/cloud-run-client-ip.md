# Cloud Run client IP and rate-limit identity contract

Status: **blocked for the current Firebase Hosting rewrite topology**. The
application now supports a safe, opt-in edge header contract for an external
Application Load Balancer, but it must not be enabled for Firebase Hosting
rewrites. The default remains fail-closed: no forwarding header is trusted and
the socket peer is used.

## Summary

- Firebase Hosting rewrites to Cloud Run do not provide a documented,
  unspoofable client IP header.
- Cloud Run's container contract does not guarantee a client IP header. The
  immediate peer inside a Cloud Run container is infrastructure, not the
  browser.
- Trusting `X-Forwarded-For`, `Forwarded`, `X-Real-IP`, `X-Client-IP`, or a
  Google/Fastly CIDR list would let a client choose its own rate-limit
  identity, or would rely on unstable infrastructure ranges.
- With no trusted client IP source, every user behind the current Firebase
  Hosting rewrite shares one rate-limit bucket. This is fail-closed against
  spoofing, but it can throttle unrelated users. It is an availability and
  correctness problem, not an authentication bypass.
- The safe production architecture is an external Application Load Balancer
  with a serverless NEG for Cloud Run, a custom request header set by the load
  balancer, Cloud Run ingress restricted to load balancing, the default
  `run.app` URL disabled, and a shared header secret.
- That architecture is implemented in the application as an opt-in contract.
  It is not active until deployment migrates off the Firebase Hosting API
  rewrite and sets `TRUSTED_CLIENT_IP_HEADER` and `TRUSTED_CLIENT_IP_SECRET`.

## Current topology and failure mode

`firebase.production-rust.json` rewrites `/api{,/**}` and `/health{,/**}` to
the Cloud Run service `examshield-rust-candidate`. The Rust service binds
`0.0.0.0:PORT` and uses Axum `ConnectInfo<SocketAddr>` for the peer address.

In that topology:

1. The browser connects to Firebase Hosting.
2. Firebase Hosting's front end connects to Cloud Run.
3. Cloud Run's own front end reaches the container.
4. The container's socket peer is a Cloud Run infrastructure address, not the
   browser.

The application defaults `TRUSTED_PROXY_CIDRS` to empty. It strips
`X-Forwarded-For`, `X-Real-IP`, and `Forwarded` before any handler runs. As a
result every login IP bucket and every student unlock bucket is keyed by the
same Cloud Run peer address. A shared fixed window means one busy client can
consume the bucket for everyone else.

This behavior is intentional until a verifiable boundary exists. It does not
weaken the limit: the limit still applies, but to the shared peer instead of
the real client.

## What the official documentation establishes

### Cloud Run does not document a trusted client IP header

The Cloud Run container runtime contract describes `PORT`, `K_SERVICE`,
`K_REVISION`, `K_CONFIGURATION`, header syntax, and network connectivity. It
does not define a client IP header or state that any forwarded header is
overwritten.

Source: <https://cloud.google.com/run/docs/reference/container-contract>

### Direct `run.app` access bypasses the load balancer

Cloud Run ingress settings are network-level. The documented `internal` and
`internal-and-cloud-load-balancing` settings exist to stop direct internet
access to the `run.app` URL. Google explicitly says that without the proper
ingress setting, users can bypass the load balancer, Cloud Armor, TLS
certificates, and other edge controls.

Source: <https://cloud.google.com/run/docs/securing/ingress>

### Firebase Hosting rewrites use the default Cloud Run URL

The Firebase Hosting integration expects the Cloud Run service to allow
unauthenticated invocations. The rewrite block names `serviceId` and `region`;
Firebase Hosting invokes the service's default URL. Cloud Run's ingress
documentation lists Firebase Hosting and Firebase App Hosting as consumers of
the default `run.app` URL.

Sources:

- <https://firebase.google.com/docs/hosting/cloud-run>
- <https://cloud.google.com/run/docs/securing/ingress#disable-url>
- <https://firebase.google.com/docs/hosting/full-config>

Firebase Hosting rewrite documentation describes path, method, and `pinTag`
behavior. It does not define a client IP request header, a trusted proxy
header, or a way to make the origin authenticate that a request came from
Firebase Hosting.

### `X-Forwarded-For` is not a trust anchor

Any client can send `X-Forwarded-For`. Any proxy can append to it. The safe
algorithm is to trust only the suffix that a proxy you control added. In the
current path there is no such proxy suffix that the application can verify:

- The public `run.app` URL is reachable.
- Firebase Hosting introduces undocumented hops.
- The last hop observed by the container can be Google infrastructure.
- CIDR lists for Google and Fastly are not a stable request contract.

The same reasoning applies to `X-Real-IP`, `Forwarded`, and any other
client-supplied forwarding header. This is why the middleware removes them
even when they are not trusted.

### Google Cloud does document a safe load balancer header contract

For global external Application Load Balancers, custom request headers support
the `{client_ip_address}` variable. The documentation states that headers added
by the load balancer overwrite existing headers with the same name. The limit
is 8 KB and 16 request headers per backend service.

Source: <https://cloud.google.com/load-balancing/docs/https/custom-headers>

For regional external Application Load Balancers, URL map header actions
support `client_ip_address`, and a request header action with `replace: True`
replaces a client-supplied value.

Source: <https://cloud.google.com/load-balancing/docs/https/custom-headers-regional>

With the load balancer as the only public ingress path, a custom header that
the load balancer overwrites is a trustworthy client IP contract. Adding a
shared secret to the header value makes forgery fail even if an internal caller
can reach Cloud Run.

Cloud Armor also documents client-IP-aware rules (`origin.ip`) and an `XFF-IP`
rate-limit key, but the application still needs a client identity for its own
fixed-window buckets.

Source: <https://cloud.google.com/armor/docs/security-policy-overview>

## Application behavior implemented in this change

`Config` has two mutually exclusive client IP sources.

1. `TRUSTED_PROXY_CIDRS` (existing): trust `X-Forwarded-For` only when the
   immediate peer is inside an explicitly configured network. This remains for
   a self-hosted reverse proxy whose peer address is stable and known.
2. `TRUSTED_CLIENT_IP_HEADER` + `TRUSTED_CLIENT_IP_SECRET` (new): trust one
   custom header whose value is `<client-ip>,<shared secret>`. The load
   balancer overwrites the whole header. The application compares the secret in
   constant time.

Both are off by default. The following are rejected at configuration parse or
serve validation time, before the listener starts:

- a `/0` entry in `TRUSTED_PROXY_CIDRS`;
- both sources configured together;
- a trusted header without a secret, or a secret without a header;
- a header name that is not a private `x-` custom header;
- a header name that is `x-forwarded-for`, `x-real-ip`, `x-client-ip`,
  `x-user-ip`, `forwarded`, `cdn-loop`, or a Google/Amazon reserved name;
- a secret shorter than 32 bytes, longer than 512 bytes, containing a comma, or
  containing non-visible ASCII.

Request handling:

- `X-Forwarded-For`, `X-Real-IP`, `Forwarded`, and the configured edge header
  are removed before downstream handlers.
- If the edge header is configured, its secret must match exactly and its IP
  must parse. Duplicate header values, a missing secret, a wrong secret, or a
  malformed IP fall back to the socket peer. They never fail open.
- If the edge header is not configured, the existing trusted-proxy walk over
  `X-Forwarded-For` runs only when the immediate peer is in
  `TRUSTED_PROXY_CIDRS`.
- A configured edge header and `TRUSTED_PROXY_CIDRS` cannot be combined, so
  there is exactly one identity source per deployment.

## Required production architecture for per-client limits

Do not enable the edge header while the API is served through the Firebase
Hosting rewrite.

1. Create an external Application Load Balancer with a serverless NEG pointing
   at the Cloud Run service. Prefer a global external Application Load
   Balancer, or use a regional external Application Load Balancer with URL map
   header actions.
2. Add a custom request header on the load balancer:

   ```
   X-Examshield-Client-IP: {client_ip_address},<EDGE_SECRET>
   ```

   `EDGE_SECRET` is a random value of at least 32 bytes. Store it in Secret
   Manager and in the application environment. Do not ship it to browsers.
3. Set Cloud Run ingress to `internal-and-cloud-balancing` and disable the
   default `run.app` URL. Confirm direct requests to the old URL fail.
4. Move API DNS and TLS to the load balancer. Serve static assets from a Cloud
   Storage backend bucket on the same load balancer, or keep Firebase Hosting
   for static assets on a separate host and point the browser API origin at the
   load balancer. Update `ALLOWED_ORIGIN` and the client API base URL.
5. Set the application environment:

   ```
   TRUSTED_CLIENT_IP_HEADER=x-examshield-client-ip
   TRUSTED_CLIENT_IP_SECRET=<EDGE_SECRET>
   ```

   Leave `TRUSTED_PROXY_CIDRS` unset.
6. Optionally add Cloud Armor to the same backend service for edge rate limits.
   Cloud Armor is defense in depth; the application still needs the header for
   its own buckets.
7. Deploy and verify the checks below.

Example global load balancer header flag (the secret must not be committed):

```
gcloud compute backend-services update BACKEND_SERVICE_NAME \
  --global \
  --custom-request-header='X-Examshield-Client-IP:{client_ip_address},REPLACE_WITH_SECRET'
```

For a regional external load balancer, use a URL map `headerAction`:

```yaml
headerAction:
  requestHeadersToAdd:
    - headerName: X-Examshield-Client-IP
      headerValue: "{client_ip_address},REPLACE_WITH_SECRET"
      replace: True
```

## Verification checklist

- [ ] A direct request to the Cloud Run `run.app` URL is refused after ingress
      restriction and default URL disablement.
- [ ] A request through the load balancer reaches `/health/live`.
- [ ] A forged `X-Examshield-Client-IP: 203.0.113.99,<wrong>` header is ignored
      and rate limits still key the real client. The integration tests cover
      this without a deployed environment.
- [ ] A forged `X-Forwarded-For` header cannot create a new bucket.
- [ ] Two different client IPs receive independent login IP buckets.
- [ ] One client remains limited at the existing threshold; the limit and
      window were not weakened.
- [ ] The configured secret does not appear in logs, error responses, or
      `Debug` output.
- [ ] Secret rotation is rehearsed: update Secret Manager and the load
      balancer header together, then restart the Cloud Run revision.

## Migration blockers and follow-ups

- The current Firebase Hosting rewrite path cannot supply this contract.
  Removing that rewrite for `/api` and `/health` is a deployment and DNS
  change, not an application change.
- The ALB header contract must be confirmed in staging before production. The
  official documentation describes overwrite behavior, but the deployed
  configuration must be observed.
- Internal callers that can reach Cloud Run through the same project or VPC
  could still send the header. The shared secret prevents them from forging a
  client IP unless they can read Secret Manager.
- The application treats the edge header as one identity source. Do not
  configure both the edge header and `TRUSTED_PROXY_CIDRS`; startup rejects the
  combination.
- Firebase App Hosting's `x-fah-client-ip` is not part of this contract. It is
  an App Hosting header, not a documented Firebase Hosting rewrite header, and
  this deployment does not use App Hosting.
