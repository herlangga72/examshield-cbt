#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

PROJECT="${FIREBASE_PROJECT:-$(node -e "const fs=require('fs');const c=JSON.parse(fs.readFileSync('.firebaserc','utf8'));process.stdout.write(c.projects.default)")}"
REGION="${CLOUD_RUN_REGION:-asia-southeast2}"
SERVICE="${CLOUD_RUN_SERVICE:-examshield}"
CREDENTIALS="${DEPLOY_CREDENTIALS:-.deploy-credentials.txt}"

if [[ ! -f "$CREDENTIALS" ]]; then
	echo "Missing $CREDENTIALS. Create it from .deploy-credentials.example.txt first." >&2
	exit 1
fi

field() {
	awk -F': ' -v key="$1" '$0 ~ "^" key ": " { sub("^" key ": ", ""); print; exit }' "$CREDENTIALS"
}

env_value() {
	awk -F= -v key="$1" '$0 ~ "^" key "=" { sub("^" key "=", ""); print; exit }' "$CREDENTIALS"
}

SUPERADMIN_PASSWORD="$(field 'Superadmin password')"
TEACHER_PASSWORD="$(field 'Teacher password')"
EXIT_PIN="$(field 'Exit PIN')"
DEFAULT_EXAM_PIN="$(field 'Default exam PIN')"
SESSION_SECRET="$(env_value SESSION_SECRET)"
GOOGLE_FORM_URL="$(env_value GOOGLE_FORM_URL)"

for value in "$SUPERADMIN_PASSWORD" "$TEACHER_PASSWORD" "$EXIT_PIN" "$DEFAULT_EXAM_PIN" "$SESSION_SECRET" "$GOOGLE_FORM_URL"; do
	if [[ -z "$value" ]]; then
		echo "A required value is missing from $CREDENTIALS." >&2
		exit 1
	fi
done

echo "Deploying $SERVICE to Cloud Run ($PROJECT / $REGION)..."
gcloud run deploy "$SERVICE" \
	--source . \
	--project="$PROJECT" \
	--region="$REGION" \
	--platform=managed \
	--allow-unauthenticated \
	--service-account="examshield-run@$PROJECT.iam.gserviceaccount.com" \
	--build-service-account="projects/$PROJECT/serviceAccounts/examshield-build@$PROJECT.iam.gserviceaccount.com" \
	--port=8080 \
	--memory=512Mi \
	--cpu=1 \
	--min-instances=0 \
	--max-instances=3 \
	--timeout=60 \
	--set-env-vars="DATA_DRIVER=firestore,FIREBASE_PROJECT_ID=$PROJECT,GOOGLE_FORM_URL=$GOOGLE_FORM_URL,SUPERADMIN_USERNAME=superadmin,SUPERADMIN_PASSWORD=$SUPERADMIN_PASSWORD,TEACHER_USERNAME=guru,TEACHER_PASSWORD=$TEACHER_PASSWORD,EXIT_PIN=$EXIT_PIN,DEFAULT_EXAM_PIN=$DEFAULT_EXAM_PIN,SESSION_SECRET=$SESSION_SECRET,ORIGIN=https://$PROJECT.web.app,PROTOCOL_HEADER=x-forwarded-proto,HOST_HEADER=x-forwarded-host" \
	--quiet

echo "Deploying Firestore rules and Firebase Hosting..."
npm_config_engine_strict=false npx --yes firebase-tools@latest deploy \
	--only firestore:rules,hosting \
	--project "$PROJECT" \
	--non-interactive

echo "Done: https://$PROJECT.web.app"
