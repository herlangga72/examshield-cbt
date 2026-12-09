# Cloud Run cost per exam hour (measured 7-9 December)

Computed from Cloud Monitoring usage for `examshield-rust-candidate`
(`examshield-cbt-2026`, `asia-southeast2`) and the Cloud Billing Catalog SKU
prices for Jakarta. There is no BigQuery billing export in this project, so
these are computed marginal costs, not invoice lines.

## Unit prices used

Fetched from `cloudbilling.googleapis.com` on 2026-12-09 for
`asia-southeast2`. The service uses request-based billing (`--cpu-throttling`),
which selects the Tier 2 SKUs.

| SKU | Price |
|---|---|
| Services CPU Tier 2 (request-based) | $0.0000336 per vCPU-second |
| Services Memory Tier 2 (request-based) | $0.0000035 per GiB-second |
| Requests | $0.00 per request |
| Network internet egress Asia Pacific | $0.12 per GiB |

Cost = `vCPU-seconds x 0.0000336 + GiB-seconds x 0.0000035 + bytes out x rate`.

## Observed hourly usage

Times are UTC; exams ran 07:00-10:00 WIB (00:00-03:00 UTC).

| Hour (UTC) | Requests | vCPU-s | GiB-s | Sent MB | Cost |
|---|---|---|---|---|---|
| Dec 08 00:00 | 25,154 | 1,446.4 | 1,388.0 | 160.8 | $0.053 |
| Dec 08 01:00 | 45,968 | 2,616.0 | 2,616.0 | 301.4 | $0.097 |
| Dec 08 02:00 | 18,591 | 1,506.7 | 1,497.7 | 216.6 | $0.056 |
| Dec 09 00:00 | 28,716 | 1,305.1 | 1,294.7 | 142.0 | $0.048 |
| Dec 09 01:00 | 23,703 | 3,361.8 | 3,357.5 | 325.9 | $0.125 |
| Dec 09 02:00 | 6,612 | 924.4 | 924.4 | 141.0 | $0.034 |
| Dec 09 03:00 | 7,488 | 824.5 | 820.1 | 139.1 | $0.031 |

Totals for 7-9 December: 13,387 vCPU-s ($0.450), 12,453 GiB-s ($0.044),
158,813 requests ($0). Egress up to 1.49 GB, which is not billed when the
traffic leaves through the Hosting front end.

## Result

| Question | Answer |
|---|---|
| Peak exam hour (46k requests, roughly 100 concurrent students) | **$0.10** |
| Average exam hour across the seven measured hours | **$0.06** |
| One 1-hour exam for 1,000 students (linear extrapolation) | **~$1.00** |
| Cost per student per exam hour | **~$0.001** |
| 3-day total, 7-9 December | **$0.49** |

The Cloud Run monthly free tier is 180,000 vCPU-seconds and 360,000 GiB-seconds
per billing account. Three days of traffic used 7 percent of it, so the invoice
line is likely $0 while the account stays under the shared free tier.

## Why the bill is small and where the real lever is

At peak the instance spent 2,616 vCPU-seconds on 45,968 requests, about 57 ms of
instance time per request. CPU p95 was 4.8 percent and memory p95 was 2-12
percent, so almost all of that 57 ms is waiting on the Turso round trip, not
computing. The cost is therefore proportional to request duration, not load:

- Raising concurrency from 40 to 80 absorbs exam-start bursts in fewer
  instances and cold starts. It does not change steady-state cost because
  requests rarely overlap (average instance count 0.6-1.6).
- Lowering CPU to 0.5 vCPU is not possible while keeping concurrency above 1:
  Cloud Run requires concurrency 1 below 1 vCPU, which would multiply instance
  time for a burst.
- Memory cannot drop to 512 MiB because the measured startup peak is 683 MB.
- The real lever is request duration. The heartbeat snapshot cache removes the
  per-beat Turso read and the empty 204 removes the response body, so the hot
  path drops from tens of milliseconds to a few. At the same traffic the
  projected peak hour falls to roughly $0.02-0.05.

## Reproduce

```bash
# Hourly usage
gcloud monitoring dashboards list  # or use the Monitoring API timeSeries endpoint
# metric.type="run.googleapis.com/container/cpu/allocation_time"
# metric.type="run.googleapis.com/container/memory/allocation_time"
# resource.labels.service_name="examshield-rust-candidate"
# alignmentPeriod=3600s, perSeriesAligner=ALIGN_SUM

# Prices
gcloud auth print-access-token | xargs -I{} curl -s \
  -H "Authorization: Bearer {}" \
  "https://cloudbilling.googleapis.com/v1/services/152E-C115-5142/skus?currencyCode=USD"
```
