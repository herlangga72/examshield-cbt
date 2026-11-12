#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

PROJECT="${FIREBASE_PROJECT:-$(node -e "const fs=require('fs');const c=JSON.parse(fs.readFileSync('.firebaserc','utf8'));process.stdout.write(c.projects.default)")}"
REGION="${CLOUD_RUN_REGION:-asia-southeast2}"
TRIGGER="${CLOUDBUILD_TRIGGER:-examshield-github-push}"
CI_SA="projects/$PROJECT/serviceAccounts/examshield-cicd@$PROJECT.iam.gserviceaccount.com"

TRIGGER_ID="$(gcloud builds triggers describe "$TRIGGER" --project="$PROJECT" --region="$REGION" --format='value(id)')"
if [[ -z "$TRIGGER_ID" ]]; then
	echo "Trigger $TRIGGER not found." >&2
	exit 1
fi

gcloud builds triggers delete "$TRIGGER_ID" --project="$PROJECT" --region="$REGION" --quiet

# The GitHub webhook URL uses the trigger name, not the resource ID, so
# recreating the trigger with the same name keeps the existing hook valid.
gcloud builds triggers create webhook \
	--name="$TRIGGER" \
	--project="$PROJECT" \
	--region="$REGION" \
	--description='Deploy ExamShield CBT on push' \
	--secret="projects/$PROJECT/secrets/github-webhook-secret/versions/1" \
	--service-account="$CI_SA" \
	--inline-config=cloudbuild.yaml \
	--substitutions='_SRC=/workspace/src,_REPO_URL=git@github.com:herlangga72/examshield-cbt.git' \
	--quiet

echo "Updated Cloud Build trigger $TRIGGER with the current cloudbuild.yaml."
