# Releasing

1. Set the version in the workspace `Cargo.toml` and add a dated entry with items to
   `CHANGELOG.md`.
2. Run every check: `PM_FIPS_ENV=<folder>/env.sh bash ci.sh all`. It must end with `ci: ok (all)`.
3. On the commit to publish: `ci/release-check.sh <remote published to>`.
4. Tag it `vX.Y.Z` and push the tag. A published tag never moves.
