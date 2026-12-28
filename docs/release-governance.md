# Release Governance

## Release branch and tag policy

- No direct production deploy from `main`.
- Cut release candidates from `rc/<version>` branches.
- Tag RCs as `v<major>.<minor>.<patch>-rc<iteration>`.
- Promote to GA only after checklist completion and soak sign-off.

The [governance workflow](../.github/workflows/release-governance.yml)
checks pushes and pull requests targeting `main` and `rc/**`.
The [release workflow](../.github/workflows/release.yml) runs on
`v*` tag pushes, published releases and manual dispatch. A tag push
starts TestPyPI staging. Production PyPI jobs require a published GitHub
release with a tag starting with `v`. The RC branch naming and sign-off
rules above are operator policy.

## Required controls

1. Review the dependency report against the [audit policy](../ci/pillow_audit_policy.sh).
2. Retain the environment SBOM and the wheel and source distributions.
3. Verify the governance bundles for the distributions, SBOM and dependency
   report. The [governance script](../scripts/release_governance_check.sh)
   requires Cosign but skips keyless signing without a CI OIDC token. Local success alone
   does not establish that signatures exist.
4. Check the release workflow separately for Sigstore signatures and the
   SLSA provenance attestation attached to the GitHub Release.
5. The build sets `SOURCE_DATE_EPOCH` from the commit timestamp for
   reproducibility. Compare artifact hashes before asserting byte identity.
6. Rollback drill executed on staging (`scripts/rollback_drill.py`;
   artifact in `artifacts/rollback-drill/`).
7. Load profile + baseline captured (`scripts/load_profile.py` and
   `scripts/capture_rc_baseline.sh`; artifacts under `artifacts/`).

## Release checklist

1. Baseline capture complete (`scripts/capture_rc_baseline.sh`).
2. Artifact verification complete (`scripts/verify_package_artifacts.py`), including wheel/sdist metadata, package data, frontend assets for `provide-uterm-server`, import roots, and console entry points for every published Python package.
3. Supply-chain checks complete (`scripts/release_governance_check.sh`).
4. SLO/load test report attached (`scripts/load_profile.py` output).
5. On-call reviewed the [runbook](operations/runbook.md) and [SLO thresholds](operations/slo.md).
