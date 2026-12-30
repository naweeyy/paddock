#!/bin/sh
# Publish a version from develop: set it everywhere, commit it on develop,
# fast-forward main to develop, tag main and push. GitHub Actions then builds the
# Mac app and the Windows agent, signs them and publishes the release that the
# installers and the auto-updates use.
#
#   scripts/release.sh 0.2.0            (from a clean develop)
#   scripts/release.sh 0.2.0 --no-push  (commit, merge and tag only)
set -eu

cd "$(dirname "$0")/.."
VERSION="${1:-}"
case "$VERSION" in
    [0-9]*.[0-9]*.[0-9]*) ;;
    *) echo "usage: scripts/release.sh X.Y.Z [--no-push]" >&2; exit 2 ;;
esac
TAG="v$VERSION"

[ "$(git rev-parse --abbrev-ref HEAD)" = develop ] || { echo "not on develop" >&2; exit 1; }
[ -z "$(git status --porcelain --untracked-files=no)" ] || { echo "uncommitted changes" >&2; exit 1; }
! git rev-parse -q --verify "refs/tags/$TAG" > /dev/null || { echo "$TAG already exists" >&2; exit 1; }

sed -i '' -e "/^\[workspace.package\]/,/^\[/ s/^version = \".*\"/version = \"$VERSION\"/" Cargo.toml
(cd app && npm version "$VERSION" --no-git-tag-version --allow-same-version > /dev/null)
cargo update -q --workspace

git add Cargo.toml Cargo.lock app/package.json app/package-lock.json
git commit -q -m "chore(release): $TAG"
git checkout -q main
git merge -q --ff-only develop
git tag -a "$TAG" -m "Paddock $TAG"
git checkout -q develop
echo "Tagged $TAG on main."

if [ "${2:-}" = "--no-push" ]; then
    echo "Push later with: git push origin main develop $TAG"
else
    git push origin main develop "$TAG"
    echo "Pushed: the release workflow builds and publishes $TAG."
fi
