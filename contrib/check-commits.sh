#!/usr/bin/env sh
set -e

log_info() { echo "[INFO] $1"; }
log_error() { echo "[ERROR] $1" >&2; exit 1; }

parse_commit() {
	COMMIT_HASH=$(echo "$1" | awk '{print $1}')
	COMMIT_MSG=$(echo "$1" | sed 's/^[a-f0-9]* //')

	log_info "Commit found: $COMMIT, Parsed into $COMMIT_HASH: $COMMIT_MSG"
}

run_checks() {
	just prechecks

	case "${COMMIT_MSG}" in
		BROKEN:*)
			log_info "Skipping commit hash ${COMMIT_HASH} (due to commit message prefix) \"${COMMIT_MSG}\""
			;;
		*)
			just check
			;;
	esac
}

BASE_BRANCH="origin/master"
FEATURE_BRANCH="origin/${CI_COMMIT_SOURCE_BRANCH}"
log_info "Rebasing: ${FEATURE_BRANCH} into ${BASE_BRANCH}"

git fetch --prune origin "+refs/heads/*:refs/remotes/origin/*"

BASE_COMMIT=$(git merge-base ${BASE_BRANCH} ${FEATURE_BRANCH})
if [ -z "$BASE_COMMIT" ]; then
	log_error "Error: Could not determine base commit between ${BASE_BRANCH} and ${FEATURE_BRANCH}"
fi
log_info "Branch base commit: ${BASE_COMMIT}"

COMMITS=$(git log --oneline --reverse ${BASE_COMMIT}..${FEATURE_BRANCH})
if [ -z "$COMMITS" ]; then
	log_error "No commits found between ${BASE_COMMIT} and ${FEATURE_BRANCH}."
fi

git config --global user.email "ci@codeberg.org"
git config --global user.name "ci"
git checkout ${BASE_BRANCH}

CHERRY_PICK_FAILURE=false

echo "$COMMITS" | while IFS= read -r COMMIT; do
	# Skip empty lines
	[ -z "$COMMIT" ] && continue

	parse_commit "$COMMIT"

	if git cherry-pick ${COMMIT_HASH}; then
		run_checks
	else
		git cherry-pick --abort
		log_info "Cherry pick failure for commit $COMMIT_HASH"
		CHERRY_PICK_FAILURE=true
		break
	fi
done

if [ "$CHERRY_PICK_FAILURE" = "true" ]; then
	log_info "Cherry-picking failed, running alternative workflow..."
	echo "$COMMITS" | while IFS= read -r COMMIT; do
		# Skip empty lines
		[ -z "$COMMIT" ] && continue

		parse_commit "$COMMIT"

		git checkout ${COMMIT_HASH}

		run_checks
	done
fi