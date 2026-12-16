# Antigravity

UsageDeck tracks the shared Gemini and Claude quota pools reported by Antigravity.

## What it tracks

| Metric        | Meaning                                             |
| ------------- | --------------------------------------------------- |
| Session       | Shared Gemini pool in the rolling 5-hour window     |
| Weekly        | Shared Gemini pool in the weekly window             |
| Claude        | Shared non-Gemini pool in the rolling 5-hour window |
| Claude Weekly | Shared non-Gemini pool in the weekly window         |

The information icon beside a measured quota identifies its source. When a source reports only
some windows, the dashboard shows the available measurements and explains the missing window.

## Sign-in and local data

Sign in through Antigravity or run `agy`. UsageDeck prefers the quota and reset times reported by
`agy usage --json` when the installed CLI supports it. It can also discover a compatible running
Antigravity language server or reuse Antigravity's locally stored credentials to read Google's
Cloud Code quota data. With older per-model reports, the session row uses the lowest measured
remaining percentage in the pool and that model's reset time. The weekly row requires a reported
weekly quota bucket.

On macOS, UsageDeck checks for the Gemini Keychain entry using its service and account names.
If the CLI or language server cannot supply both windows, the cloud fallback can use the credential
when Keychain already permits access. If access would require a dialog, UsageDeck skips that read
and keeps any available quota measurements.

## Troubleshooting

- **Not signed in** — open Antigravity or run `agy`, complete sign-in, then refresh UsageDeck.
- **Sign-in expired** — authenticate again in Antigravity or with `agy`.
- **Credentials could not be read** — reopen Antigravity so its local sign-in state can be restored.
- **`agy usage --json` timed out** — the CLI took longer than 20 seconds to answer. Refresh again, or
  run the command in a terminal to see why it is slow.
- **Usage temporarily unavailable** — wait briefly and refresh again.
