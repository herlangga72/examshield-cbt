//! Task D1: exam repository behavior against the committed SQL schema.
//!
//! The repository is imported from the public `examshield_backend` crate and
//! only an isolated local libSQL database is used. The tests never read
//! `.env`, connect to Turso, or touch a deployed service.
//!
//! Covered behavior:
//! * create/list/find/delete in stored insertion order,
//! * public projections that never expose PINs, per-exam URLs or the global URL,
//! * teacher projection fields,
//! * per-exam URL wins, otherwise the global URL applies only when enabled,
//! * PIN shuffle preserving the legacy PIN length rules,
//! * legacy schedule validation order and messages, including the intentionally
//!   permissive `2026-02-31` / `25:99` textual schedule,
//! * parameter binding for untrusted IDs, subjects and URLs.

#![cfg(feature = "test-local")]

use examshield_backend::{exams, storage};

use exams::repository::{
    new_exam_id, pin_length, resolve_form_url, Exam, ExamRepository, ExamRepositoryError,
    ExamValidationError, NewExam, PublicExam, TeacherExam,
};
use storage::{migrate::run_embedded_migrations, SqlValue, StorageError, Store};
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    store: Store,
}

impl Fixture {
    async fn new() -> Self {
        let dir = TempDir::new().expect("temp dir");
        let store = Store::open_local(dir.path().join("exams.db"))
            .await
            .expect("open isolated local database");
        run_embedded_migrations(&store)
            .await
            .expect("apply committed migrations");
        Self { _dir: dir, store }
    }

    fn repository(&self) -> ExamRepository<'_> {
        ExamRepository::new(&self.store)
    }
}

fn new_exam(
    subject: &str,
    date: &str,
    start_time: &str,
    end_time: &str,
    duration: f64,
    pin: &str,
    url: &str,
) -> NewExam {
    NewExam::from_request(subject, date, start_time, end_time, duration, pin, url)
        .expect("exam input should be valid")
}

fn sample_exam(pin: &str) -> NewExam {
    new_exam("Matematika", "2026-11-16", "08:00", "09:30", 90.0, pin, "")
}

#[tokio::test]
async fn create_list_find_delete_round_trip_preserves_stored_order() {
    let fixture = Fixture::new().await;
    let repository = fixture.repository();

    let first = sample_exam("1234");
    let second = new_exam(
        "Bahasa Indonesia",
        "2026-11-17",
        "10:00",
        "11:00",
        60.0,
        "12345",
        "https://docs.google.com/forms/d/e/example/viewform",
    );

    let created_first = repository.create(&first).await.expect("create first exam");
    let created_second = repository
        .create(&second)
        .await
        .expect("create second exam");

    assert_eq!(created_first.id, first.id);
    assert_eq!(created_first.subject, "Matematika");
    assert_eq!(created_first.duration, 90);
    assert!(created_first.uses_global_url);
    assert_eq!(created_first.url, "");
    assert_eq!(created_first.created_at.len(), 24);
    assert!(created_first.created_at.ends_with('Z'));
    assert_eq!(created_second.url, second.url);
    assert!(!created_second.uses_global_url);

    let list = repository.list().await.expect("list exams");
    assert_eq!(
        list.iter().map(|exam| exam.id.as_str()).collect::<Vec<_>>(),
        vec![first.id.as_str(), second.id.as_str()],
        "list must preserve insertion order"
    );

    let found = repository
        .find(&second.id)
        .await
        .expect("find exam")
        .expect("exam exists");
    assert_eq!(found, created_second);

    assert!(repository
        .delete(&first.id)
        .await
        .expect("delete existing exam"));
    assert!(
        !repository
            .delete(&first.id)
            .await
            .expect("delete missing exam"),
        "deleting a missing exam reports no affected row"
    );
    assert!(repository
        .find(&first.id)
        .await
        .expect("find deleted exam")
        .is_none());
    assert_eq!(repository.list().await.expect("list after delete").len(), 1);
}

#[tokio::test]
async fn combined_reads_return_exam_and_global_form_url_in_one_query() {
    let fixture = Fixture::new().await;
    let repository = fixture.repository();
    let created = repository
        .create(&sample_exam("1234"))
        .await
        .expect("create exam");

    fixture
        .store
        .execute(
            "INSERT INTO settings (id, google_form_url) VALUES ('portal', ?1) \
             ON CONFLICT(id) DO UPDATE SET google_form_url = excluded.google_form_url",
            &[SqlValue::Text(
                "https://example.test/global-form".to_owned(),
            )],
        )
        .await
        .expect("seed settings");

    let (found, global_form_url) = repository
        .find_with_global_form_url(&created.id)
        .await
        .expect("combined find")
        .expect("exam exists");
    assert_eq!(found, created);
    assert_eq!(global_form_url, "https://example.test/global-form");

    let (exams, global_form_url) = repository
        .list_with_global_form_url()
        .await
        .expect("combined list");
    assert_eq!(exams, vec![created]);
    assert_eq!(global_form_url, "https://example.test/global-form");

    assert!(repository
        .find_with_global_form_url("exam_missing")
        .await
        .expect("missing find")
        .is_none());
}

#[tokio::test]
async fn public_projection_never_serializes_pin_or_form_url() {
    let fixture = Fixture::new().await;
    let repository = fixture.repository();

    let explicit = new_exam(
        "Kimia",
        "2026-11-18",
        "13:00",
        "14:00",
        60.0,
        "654321",
        "https://docs.google.com/forms/d/e/private-form/viewform",
    );
    let global_only = sample_exam("4321");
    repository
        .create(&explicit)
        .await
        .expect("create explicit exam");
    repository
        .create(&global_only)
        .await
        .expect("create global-url exam");

    const GLOBAL_FORM_URL: &str = "https://docs.google.com/forms/d/e/global-secret/viewform";
    let public = repository
        .list_public(GLOBAL_FORM_URL)
        .await
        .expect("public projection");
    assert_eq!(public.len(), 2);

    let explicit_public = serde_json::to_value(&public[0]).expect("public json");
    let object = explicit_public
        .as_object()
        .expect("public projection is a JSON object");
    let mut keys = object.keys().map(String::as_str).collect::<Vec<_>>();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "date",
            "duration",
            "endTime",
            "hasForm",
            "id",
            "startTime",
            "subject"
        ],
        "public projection exposes only the documented fields"
    );
    assert!(object.get("pin").is_none());
    assert!(object.get("url").is_none());
    assert!(object.get("usesGlobalUrl").is_none());
    assert_eq!(object.get("hasForm"), Some(&serde_json::Value::Bool(true)));

    let global_public = serde_json::to_value(&public[1]).expect("public json");
    assert_eq!(
        global_public.get("hasForm"),
        Some(&serde_json::Value::Bool(true)),
        "an empty exam URL uses the configured global form URL"
    );
    let serialized = serde_json::to_string(&public).expect("serialize public exams");
    assert!(
        !serialized.contains("private-form") && !serialized.contains("global-secret"),
        "public payload must not contain per-exam or global form URLs"
    );

    let teacher = repository
        .list_teacher(GLOBAL_FORM_URL)
        .await
        .expect("teacher projection");
    let teacher_json = serde_json::to_value(&teacher[0]).expect("teacher json");
    assert_eq!(teacher_json.get("pin"), Some(&serde_json::json!("654321")));
    assert_eq!(
        teacher_json.get("url"),
        Some(&serde_json::json!(
            "https://docs.google.com/forms/d/e/private-form/viewform"
        ))
    );
    assert_eq!(
        teacher_json.get("usesGlobalUrl"),
        Some(&serde_json::json!(false))
    );

    let teacher_global = serde_json::to_value(&teacher[1]).expect("teacher json");
    assert_eq!(
        teacher_global.get("url"),
        Some(&serde_json::json!("")),
        "teacher projection reports the stored URL, not the resolved one"
    );
    assert_eq!(
        teacher_global.get("usesGlobalUrl"),
        Some(&serde_json::json!(true))
    );
}

#[tokio::test]
async fn duplicate_exam_id_is_a_sanitized_conflict() {
    let fixture = Fixture::new().await;
    let repository = fixture.repository();

    let exam = sample_exam("1234");
    repository.create(&exam).await.expect("create exam");

    let mut duplicate = sample_exam("5678");
    duplicate.id = exam.id.clone();
    let error = repository
        .create(&duplicate)
        .await
        .expect_err("duplicate exam ID must fail");
    assert!(matches!(
        error,
        ExamRepositoryError::Storage(StorageError::Conflict)
    ));
    assert_eq!(repository.list().await.expect("list exams").len(), 1);
}

#[tokio::test]
async fn delete_keeps_attempts_and_their_subject_snapshot() {
    let fixture = Fixture::new().await;
    let repository = fixture.repository();

    let created = repository
        .create(&sample_exam("1234"))
        .await
        .expect("create exam");
    fixture
        .store
        .execute(
            "INSERT INTO attempts \
             (id, exam_id, subject, student_name, nisn, client_id, status, started_at, deadline, last_resume_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            &[
                SqlValue::Text("attempt_1".to_owned()),
                SqlValue::Text(created.id.clone()),
                SqlValue::Text(created.subject.clone()),
                SqlValue::Text("Siswa Contoh".to_owned()),
                SqlValue::Text("1234567890".to_owned()),
                SqlValue::Text("device-12345678".to_owned()),
                SqlValue::Text("active".to_owned()),
                SqlValue::Text("2026-11-16T01:00:00.000Z".to_owned()),
                SqlValue::Integer(1_763_264_400_000),
                SqlValue::Text("2026-11-16T01:00:00.000Z".to_owned()),
            ],
        )
        .await
        .expect("insert attempt snapshot");

    assert!(repository
        .delete(&created.id)
        .await
        .expect("delete exam with attempt"));

    let row = fixture
        .store
        .query_one(
            "SELECT exam_id, subject FROM attempts WHERE id = ?1",
            &[SqlValue::Text("attempt_1".to_owned())],
        )
        .await
        .expect("read attempt")
        .expect("attempt row remains");
    assert_eq!(row.text("exam_id"), Some(created.id.as_str()));
    assert_eq!(row.text("subject"), Some(created.subject.as_str()));
}

#[tokio::test]
async fn has_form_requires_a_resolvable_url() {
    let fixture = Fixture::new().await;
    let repository = fixture.repository();
    repository
        .create(&sample_exam("1000"))
        .await
        .expect("create exam");

    let without_global = repository
        .list_public("")
        .await
        .expect("public projection without global URL");
    assert!(!without_global[0].has_form);

    let with_global = repository
        .list_public("https://docs.google.com/forms/d/e/global/viewform")
        .await
        .expect("public projection with global URL");
    assert!(with_global[0].has_form);
}

#[tokio::test]
async fn form_url_resolution_prefers_the_exam_url_and_respects_opt_out() {
    let explicit = Exam {
        id: "exam_1".to_owned(),
        subject: "Fisika".to_owned(),
        date: "2026-11-16".to_owned(),
        start_time: "08:00".to_owned(),
        end_time: "09:00".to_owned(),
        duration: 60,
        pin: "1234".to_owned(),
        url: "https://example.test/exam".to_owned(),
        uses_global_url: false,
        created_at: "2026-11-15T00:00:00.000Z".to_owned(),
        updated_at: "2026-11-15T00:00:00.000Z".to_owned(),
    };
    assert_eq!(
        resolve_form_url(&explicit, "https://example.test/global"),
        "https://example.test/exam"
    );

    let global = Exam {
        url: String::new(),
        uses_global_url: true,
        ..explicit.clone()
    };
    assert_eq!(
        resolve_form_url(&global, "https://example.test/global"),
        "https://example.test/global"
    );

    let opted_out = Exam {
        url: String::new(),
        uses_global_url: false,
        ..explicit
    };
    assert_eq!(
        resolve_form_url(&opted_out, "https://example.test/global"),
        ""
    );
}

#[tokio::test]
async fn create_validation_matches_the_legacy_order_and_messages() {
    let subject_error = NewExam::from_request("", "2026-11-16", "08:00", "09:00", 60.0, "1234", "")
        .expect_err("empty subject");
    assert_eq!(
        subject_error,
        ExamValidationError::Schedule(exams::time::ExamScheduleError::Subject)
    );
    assert_eq!(
        subject_error.message(),
        "Mata pelajaran wajib diisi (maksimal 120 karakter)."
    );
    assert_eq!(subject_error.field(), "subject");

    let date_error =
        NewExam::from_request("Biologi", "2026-2-01", "08:00", "09:00", 60.0, "1234", "")
            .expect_err("malformed date");
    assert_eq!(
        date_error.message(),
        "Tanggal tidak valid.",
        "date validation runs before time validation"
    );

    let time_error =
        NewExam::from_request("Biologi", "2026-11-16", "8:00", "09:00", 60.0, "1234", "")
            .expect_err("malformed time");
    assert_eq!(
        time_error.message(),
        "Jam mulai dan jam selesai tidak valid."
    );

    for duration in [0.0, 601.0, 1.5, f64::NAN] {
        let duration_error = NewExam::from_request(
            "Biologi",
            "2026-11-16",
            "08:00",
            "09:00",
            duration,
            "1234",
            "",
        )
        .expect_err("invalid duration");
        assert_eq!(
            duration_error.message(),
            "Durasi harus antara 1 dan 600 menit."
        );
    }

    for pin in ["123", "1234567", "12a4", "１２３４"] {
        let pin_error =
            NewExam::from_request("Biologi", "2026-11-16", "08:00", "09:00", 60.0, pin, "")
                .expect_err("invalid pin");
        assert_eq!(
            pin_error,
            ExamValidationError::Pin,
            "PIN validation runs after the schedule"
        );
        assert_eq!(pin_error.message(), "PIN ujian harus 4-6 digit angka.");
        assert_eq!(pin_error.field(), "pin");
    }

    for url in [
        "ftp://example.test/form",
        "javascript:alert(1)",
        "/relative/form",
        "https://",
        "https://exa mple.test/form",
    ] {
        let url_error =
            NewExam::from_request("Biologi", "2026-11-16", "08:00", "09:00", 60.0, "1234", url)
                .expect_err("invalid form url");
        assert_eq!(url_error, ExamValidationError::FormUrl);
        assert_eq!(url_error.message(), "Link Google Form tidak valid.");
        assert_eq!(url_error.field(), "url");
    }

    let trimmed = NewExam::from_request(
        "  Biologi  ",
        " 2026-11-16 ",
        " 08:00 ",
        " 09:00 ",
        60.0,
        " 1234 ",
        " https://example.test/form ",
    )
    .expect("trimmed input is valid");
    assert_eq!(trimmed.subject, "Biologi");
    assert_eq!(trimmed.date, "2026-11-16");
    assert_eq!(trimmed.start_time, "08:00");
    assert_eq!(trimmed.end_time, "09:00");
    assert_eq!(trimmed.pin, "1234");
    assert_eq!(trimmed.url, "https://example.test/form");
}

#[tokio::test]
async fn repository_revalidates_directly_constructed_input() {
    let fixture = Fixture::new().await;
    let repository = fixture.repository();

    let bad_pin = NewExam {
        id: new_exam_id(),
        subject: "Biologi".to_owned(),
        date: "2026-11-16".to_owned(),
        start_time: "08:00".to_owned(),
        end_time: "09:00".to_owned(),
        duration: 60,
        pin: "12".to_owned(),
        url: String::new(),
    };
    let error = repository
        .create(&bad_pin)
        .await
        .expect_err("short PIN is rejected");
    assert!(matches!(
        error,
        ExamRepositoryError::Validation(ExamValidationError::Pin)
    ));

    let bad_url = NewExam {
        pin: "1234".to_owned(),
        url: "ftp://example.test/form".to_owned(),
        ..bad_pin
    };
    let error = repository
        .create(&bad_url)
        .await
        .expect_err("non-http URL is rejected");
    assert!(matches!(
        error,
        ExamRepositoryError::Validation(ExamValidationError::FormUrl)
    ));
    assert!(
        repository.list().await.expect("list exams").is_empty(),
        "rejected input never reaches the database"
    );
}

#[tokio::test]
async fn permissive_legacy_schedules_are_persisted_verbatim() {
    let fixture = Fixture::new().await;
    let repository = fixture.repository();

    let exam = new_exam("Sejarah", "2026-02-31", "25:99", "26:99", 45.0, "1234", "");
    let stored = repository.create(&exam).await.expect("create legacy exam");
    assert_eq!(stored.date, "2026-02-31");
    assert_eq!(stored.start_time, "25:99");
    assert_eq!(stored.end_time, "26:99");
    assert_eq!(stored.duration, 45);
}

#[tokio::test]
async fn shuffle_pin_preserves_legacy_pin_length_and_persists() {
    let fixture = Fixture::new().await;
    let repository = fixture.repository();

    for (current_pin, expected_length) in [("1234", 4usize), ("12345", 5), ("123456", 6)] {
        let exam = sample_exam(current_pin);
        let created = repository.create(&exam).await.expect("create exam");

        let updated = repository
            .shuffle_pin(&created.id)
            .await
            .expect("shuffle pin")
            .expect("exam exists");

        assert_eq!(updated.id, created.id);
        assert_eq!(updated.pin.len(), expected_length);
        assert!(
            updated.pin.bytes().all(|byte| byte.is_ascii_digit()),
            "shuffled PIN contains only ASCII digits"
        );
        assert_eq!(updated.subject, created.subject);
        assert_eq!(updated.url, created.url);
        assert_eq!(updated.uses_global_url, created.uses_global_url);

        let persisted = repository
            .find(&created.id)
            .await
            .expect("find exam")
            .expect("exam exists");
        assert_eq!(persisted.pin, updated.pin);
    }

    assert!(repository
        .shuffle_pin("exam_missing")
        .await
        .expect("shuffle missing exam")
        .is_none());
}

#[test]
fn pin_length_falls_back_to_four_for_unsupported_lengths() {
    assert_eq!(pin_length("123"), 4);
    assert_eq!(pin_length(""), 4);
    assert_eq!(pin_length("1234567"), 4);
    assert_eq!(pin_length("1234"), 4);
    assert_eq!(pin_length("12345"), 5);
    assert_eq!(pin_length("123456"), 6);
}

#[tokio::test]
async fn untrusted_values_are_bound_not_interpolated() {
    let fixture = Fixture::new().await;
    let repository = fixture.repository();

    let hostile_subject = "x'; DROP TABLE exams; --";
    let mut hostile = new_exam(
        hostile_subject,
        "2026-11-16",
        "08:00",
        "09:00",
        60.0,
        "1234",
        "",
    );
    hostile.id = "exam_' OR '1'='1".to_owned();

    let stored = repository
        .create(&hostile)
        .await
        .expect("create hostile exam");
    assert_eq!(stored.subject, hostile_subject);

    let list = repository.list().await.expect("exams table still exists");
    assert_eq!(list.len(), 1);

    assert!(repository
        .find("' OR 1=1 --")
        .await
        .expect("find with hostile id")
        .is_none());
    assert!(
        !repository
            .delete("' OR 1=1 --")
            .await
            .expect("delete with hostile id"),
        "hostile id must not delete a row"
    );
    assert!(repository
        .shuffle_pin("' OR 1=1 --")
        .await
        .expect("shuffle with hostile id")
        .is_none());
    assert_eq!(
        repository
            .list()
            .await
            .expect("list after hostile reads")
            .len(),
        1
    );
}

#[tokio::test]
async fn global_form_url_is_loaded_from_the_settings_row() {
    let fixture = Fixture::new().await;
    let repository = fixture.repository();

    assert_eq!(
        repository
            .load_global_form_url()
            .await
            .expect("load missing settings"),
        ""
    );

    fixture
        .store
        .execute(
            "INSERT INTO settings (id, google_form_url) VALUES (?1, ?2)",
            &[
                SqlValue::Text("portal".to_owned()),
                SqlValue::Text("https://docs.google.com/forms/d/e/portal/viewform".to_owned()),
            ],
        )
        .await
        .expect("insert settings");

    assert_eq!(
        repository
            .load_global_form_url()
            .await
            .expect("load settings"),
        "https://docs.google.com/forms/d/e/portal/viewform"
    );
}

#[test]
fn exam_ids_match_the_legacy_prefix_and_uuid_shape() {
    let id = new_exam_id();
    let uuid = id.strip_prefix("exam_").expect("legacy exam_ prefix");
    assert_eq!(uuid.len(), 36);
    assert_eq!(
        uuid.char_indices()
            .filter(|(_, character)| *character == '-')
            .map(|(index, _)| index)
            .collect::<Vec<_>>(),
        vec![8, 13, 18, 23]
    );
    assert!(
        uuid.chars()
            .all(|character| character == '-' || character.is_ascii_hexdigit()),
        "UUID contains only hexadecimal digits and dashes"
    );
    assert_eq!(&uuid[14..15], "4", "UUID version is 4");
    assert!(
        matches!(&uuid[19..20], "8" | "9" | "a" | "b"),
        "UUID variant bits follow RFC 4122"
    );
    assert_ne!(new_exam_id(), new_exam_id());
}

#[test]
fn projection_constructors_are_available_for_handler_wiring() {
    let exam = Exam {
        id: "exam_projection".to_owned(),
        subject: "Ekonomi".to_owned(),
        date: "2026-11-16".to_owned(),
        start_time: "08:00".to_owned(),
        end_time: "09:00".to_owned(),
        duration: 60,
        pin: "9080".to_owned(),
        url: String::new(),
        uses_global_url: true,
        created_at: "2026-11-15T00:00:00.000Z".to_owned(),
        updated_at: "2026-11-15T00:00:00.000Z".to_owned(),
    };

    let public = PublicExam::from_exam(&exam, "https://example.test/global");
    assert!(public.has_form);
    assert_eq!(public.id, exam.id);

    let teacher = TeacherExam::from_exam(&exam, "https://example.test/global");
    assert!(teacher.public.has_form);
    assert_eq!(teacher.pin, "9080");
    assert_eq!(teacher.url, "");
    assert!(teacher.uses_global_url);
}
