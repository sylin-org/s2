# Operator delight · S² and Koi

An operator asks to record audio, keep a service running or check whether a fleet can be trusted. A useful answer identifies what works now, what is missing, what S² or Koi can do about it and how we will know it worked.

This is a new release gate following the completed cross-platform coherence epic. S² owns the [finding register](FINDINGS.md), [packages](WORK_PACKAGES.md), [acceptance journeys](ACCEPTANCE.md) and [live ledger](LEDGER.md). Koi owns its implementation and the companion brief at `docs/epics/operator-delight/README.md` in its repository. Use one ledger even when the work crosses repositories.

## Operating agreement

1. Observe first, under the caller's actual identity. Distinguish missing evidence, unavailable hardware, absent software, a locked session, a policy decision and a broken provider. An unavailable measurement cannot establish a zero.
2. Volunteer the next useful action. State its scope, expected effect, cost, required privilege and reversal where possible. Prefer the product's existing supported action to a hand-edited snippet. Never widen network exposure, install an optional package, grant access or start recording just because a probe ran.
3. Apply the selected plan once. Re-read the target after the change, invalidate affected cached evidence, exercise the requested entry point and tell the operator what remains. Exit codes, JSON, human output and agent tools must agree about completion. A scheduled action needs a living owner.
4. Use the installed product and native evidence. No alternate listeners, hand-authored units, generated payloads, mock providers, test-only success paths or fabricated results. Build locally. Verify the artifact against the active executable. Keep credentials, device data, identities, addresses and log contents out of git.
5. A newly observed discrepancy gets a numbered finding and a responsible package before it can be deferred. Record evidence, impact, risk and the smallest repeatable journey. Stop a rollout on regression, preserve the previous managed configuration and verify recovery.
6. Existing regression suites remain mandatory. Only real user journeys count toward acceptance. A missing device, unavoidable access boundary or disruptive action left unperformed keeps the positive case open. No release from a partial gate.

Start with [the work packages](WORK_PACKAGES.md). The coordinator owns final sign-off.
