# Merge line audit

Each entry is an exact added line absent from its original file in the final tree.
Diff bases are each branch’s merge base with `origin/wip/print-stack-slots`. Whitespace-only lines and repeated identical lines are listed once per file; whitespace-only changes are counted separately. New line numbers refer to the source branch.
A missing line is not assumed to be a missing feature: the disposition explains combined replacements.

## origin/wip/print-backup-limits

Base `2cc3fc22c822631494a273722d268aa2a0617c4b`. 5 distinct nonblank added lines are absent verbatim; 64 blank added lines excluded.

- `crates/dutchman-print/src/backup/config.rs:86` — Extended the exhaustive config patterns and recursive secret redaction for all combined configuration fields.
  ```text
          let crate::config::Server { farm_page: _ } = server;
  ```
- `crates/dutchman-print/src/backup/container.rs:140` — Extended bounded relocation to kept recipes and project review data roots, preserving Start attempt flags.
  ```text
          "jobs.json" | "queue.json" | "saved.json" | "safety.json"
  ```
- `crates/dutchman-print/src/backup/restore.rs:113` — Extended bounded relocation to kept recipes and project review data roots, preserving Start attempt flags.
  ```text
      if !safety && !jobs && !saved {
  ```
- `crates/dutchman-print/src/backup/restore.rs:119` — Extended bounded relocation to kept recipes and project review data roots, preserving Start attempt flags.
  ```text
      if safety {
  ```
- `crates/dutchman-print/tests/backup.rs:250` — Integrated with earlier feature fields/imports without dropping its behavior; see the combined constructors and route/command coverage.
  ```text
      let output = cli(new.path(), &["backup", "restore", archive.to_str().unwrap()]);
  ```

## origin/wip/print-inbox-hiccups

Base `17046eaa7975f69ba661d8c4afdfb1755758820a`. 1 distinct nonblank added lines are absent verbatim; 76 blank added lines excluded.

- `crates/dutchman-print/src/server.rs:472` — Combined both command/route/settings paths; history now retains both result judgments and repeat advice, and access authorization covers prior feature routes before mutation.
  ```text
      if request.method() == Method::GET && request.uri().path() == "/api/v1/folders" {
  ```

## origin/wip/print-results-lasting

Base `2cc3fc22c822631494a273722d268aa2a0617c4b`. 10 distinct nonblank added lines are absent verbatim; 77 blank added lines excluded.

- `crates/dutchman-print/src/main.rs:393` — Combined both command/route/settings paths; history now retains both result judgments and repeat advice, and access authorization covers prior feature routes before mutation.
  ```text
                  | "fingerprint" | "queue" | "result",
  ```
- `crates/dutchman-print/src/main.rs:841` — Combined both command/route/settings paths; history now retains both result judgments and repeat advice, and access authorization covers prior feature routes before mutation.
  ```text
                  let records = dutchman_print::results::decorate(data, dutchman_print::history::query(data, &filter).await?).await;
  ```
- `crates/dutchman-print/src/main.rs:843` — Combined both command/route/settings paths; history now retains both result judgments and repeat advice, and access authorization covers prior feature routes before mutation.
  ```text
                      print!("{}", dutchman_print::results::csv(&records));
  ```
- `crates/dutchman-print/src/main.rs:845` — Combined both command/route/settings paths; history now retains both result judgments and repeat advice, and access authorization covers prior feature routes before mutation.
  ```text
                      for row in records {
  ```
- `crates/dutchman-print/src/main.rs:846` — Combined both command/route/settings paths; history now retains both result judgments and repeat advice, and access authorization covers prior feature routes before mutation.
  ```text
                          let record = row.record;
  ```
- `crates/dutchman-print/src/main.rs:847` — Combined both command/route/settings paths; history now retains both result judgments and repeat advice, and access authorization covers prior feature routes before mutation.
  ```text
                          println!("{}", terminal_line(&format!("{} {} {} {}{}", record.ended_at, record.printer, dutchman_print::history::outcome_label(&record.outcome),
  ```
- `crates/dutchman-print/src/main.rs:848` — Combined both command/route/settings paths; history now retains both result judgments and repeat advice, and access authorization covers prior feature routes before mutation.
  ```text
                              record.job_name.as_deref().unwrap_or("Bed clear"), row.result.as_ref().map_or(String::new(), |r| format!("; result: {}", r.text())))));
  ```
- `crates/dutchman-print/src/results/store.rs:153` — Integrated with earlier feature fields/imports without dropping its behavior; see the combined constructors and route/command coverage.
  ```text
  fn answer_valid(answer: &Answer) -> bool {
  ```
- `crates/dutchman-print/src/server.rs:1482` — Combined both command/route/settings paths; history now retains both result judgments and repeat advice, and access authorization covers prior feature routes before mutation.
  ```text
      let records = crate::results::decorate(&app.config.storage.data_dir, records).await;
  ```
- `crates/dutchman-print/src/server.rs:1485` — Combined both command/route/settings paths; history now retains both result judgments and repeat advice, and access authorization covers prior feature routes before mutation.
  ```text
          return Ok((headers, crate::results::csv(&records)).into_response());
  ```

## origin/wip/print-access-roles

Base `c91c9658266c204567c393afc4587a42d7d984ae`. 33 distinct nonblank added lines are absent verbatim; 34 blank added lines excluded.

- `crates/dutchman-print/src/access/http.rs:12` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
              not_sent: true,
  ```
- `crates/dutchman-print/src/access/http.rs:123` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
          && !rule.map_or(
  ```
- `crates/dutchman-print/src/access/http.rs:124` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
              principal.role == access::Role::Operate && principal.printers.is_none(),
  ```
- `crates/dutchman-print/src/access/http.rs:125` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
              |rule| access::allows(principal.role, rule, principal.view_may_stop),
  ```
- `crates/dutchman-print/src/access/mod.rs:13` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
      sync::{Arc, Mutex},
  ```
- `crates/dutchman-print/src/access/mod.rs:17` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
  pub const REFUSAL: &str =
  ```
- `crates/dutchman-print/src/access/mod.rs:18` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
      "Nothing was sent. This login may not do that; ask the person who runs Print for access.";
  ```
- `crates/dutchman-print/src/access/mod.rs:69` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
      verified: Mutex<Option<[u8; 32]>>,
  ```
- `crates/dutchman-print/src/access/mod.rs:105` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
                  verified: Mutex::new(known),
  ```
- `crates/dutchman-print/src/access/mod.rs:136` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
              .lock()
  ```
- `crates/dutchman-print/src/access/mod.rs:137` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
              .unwrap_or_else(std::sync::PoisonError::into_inner)
  ```
- `crates/dutchman-print/src/access/mod.rs:150` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
          *entry
  ```
- `crates/dutchman-print/src/access/mod.rs:153` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
              .unwrap_or_else(std::sync::PoisonError::into_inner) =
  ```
- `crates/dutchman-print/src/access/mod.rs:154` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
              Some(password::token(&entry.hash, password));
  ```
- `crates/dutchman-print/src/access/mod.rs:160` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
          let mut failures = self
  ```
- `crates/dutchman-print/src/access/mod.rs:161` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
              .failures
  ```
- `crates/dutchman-print/src/access/mod.rs:163` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
              .unwrap_or_else(std::sync::PoisonError::into_inner);
  ```
- `crates/dutchman-print/src/access/mod.rs:182` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
              self.failures
  ```
- `crates/dutchman-print/src/access/mod.rs:183` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
                  .lock()
  ```
- `crates/dutchman-print/src/access/mod.rs:184` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
                  .unwrap_or_else(std::sync::PoisonError::into_inner)
  ```
- `crates/dutchman-print/src/access/mod.rs:185` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
                  .remove(&ip);
  ```
- `crates/dutchman-print/src/access/policy.rs:65` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
                      actual
  ```
- `crates/dutchman-print/src/access/policy.rs:66` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
                          .next()
  ```
- `crates/dutchman-print/src/access/policy.rs:67` — Replaced with fail-closed policy for every real route, immutable cached verification, nonblocking rate bookkeeping, conservative sent evidence, and explicit scope refusals.
  ```text
                          .is_some_and(|value| !value.is_empty() && part == "{id}" || value == part)
  ```
- `crates/dutchman-print/src/access/tests.rs:106` — Strengthened the route/refusal assertions: unknown rules refuse every login; job and confirmation refusals omit unsupported not-sent evidence.
  ```text
              let path = pattern.replace("{id}", "nonexistent");
  ```
- `crates/dutchman-print/src/access/tests.rs:122` — Strengthened the route/refusal assertions: unknown rules refuse every login; job and confirmation refusals omit unsupported not-sent evidence.
  ```text
                  assert!(body.contains("\"sent\":false"));
  ```
- `crates/dutchman-print/src/access/tests.rs:193` — Strengthened the route/refusal assertions: unknown rules refuse every login; job and confirmation refusals omit unsupported not-sent evidence.
  ```text
          assert_eq!(body.contains(REFUSAL), limited, "{body}");
  ```
- `crates/dutchman-print/src/main.rs:1002` — Combined both command/route/settings paths; history now retains both result judgments and repeat advice, and access authorization covers prior feature routes before mutation.
  ```text
              Command::Access(_)
  ```
- `docs/print-api.md:1132` — Reworded for stricter prior-attempt evidence: access refusals must not claim sent:false for a job whose Start may already have been attempted.
  ```text
  | Nothing was sent. This login may not do that; ask the person who runs Print for access. | Nothing was sent |
  ```
- `docs/print-api.md:1134` — Reworded for stricter prior-attempt evidence: access refusals must not claim sent:false for a job whose Start may already have been attempted.
  ```text
  | Not found. List the resources available to this login. | Nothing was sent |
  ```
- `docs/print-api.md:2114` — Reworded for stricter prior-attempt evidence: access refusals must not claim sent:false for a job whose Start may already have been attempted.
  ```text
  closed for restricted roles and for logins limited to some printers. Role refusals return
  ```
- `docs/print-api.md:2115` — Reworded for stricter prior-attempt evidence: access refusals must not claim sent:false for a job whose Start may already have been attempted.
  ```text
  HTTP 403 with an `error` that starts with "Nothing was sent." and `sent: false`; no challenge or machine action is issued. Printer restrictions apply to
  ```
- `docs/print.md:4024` — Reworded for stricter prior-attempt evidence: access refusals must not claim sent:false for a job whose Start may already have been attempted.
  ```text
  settings route. A role refusal is HTTP 403, starts with `Nothing was sent.` and has `sent: false`.
  ```

## origin/wip/print-api-description

Base `c91c9658266c204567c393afc4587a42d7d984ae`. 2 distinct nonblank added lines are absent verbatim; 173 blank added lines excluded.

- `docs/openapi.json:3340` — Replaced by the expanded combined API description: original operations are retained, all farm routes and additive schemas are included, and references and route coverage pass the offline checker.
  ```text
              "description": "Present only when nothing was sent. Absence means may have been sent. Read fresh status; never retry an uncertain Start."
  ```
- `scripts/check-openapi.py:93` — Integrated with earlier feature fields/imports without dropping its behavior; see the combined constructors and route/command coverage.
  ```text
          if missing or (unknown and (strict or schema.get('additionalProperties') is False)):
  ```
