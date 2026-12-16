# Fixed-time test audit

Scope: integration tests and shared helpers at origin/lane/print-batch4-combined
(f807fd22418128dc068242291e1eaff5e2dec9e0). Every temporal expression is
listed below, including sleeps, freshness windows and timeout helpers inherited
by their callers. This is a static inventory, not a claim that tests passed.

The shortest guaranteed scheduling margin for a real-time deadline is zero:
a shared runner may deschedule a task for the entire budget. A bound minus a
known simulated delay gives only nominal headroom, not guaranteed headroom.
The mixed fleet test requires controls to finish before a 4 s status expiry;
its 15 s outer guard does not supply headroom for that assertion. The proxy
edge test likewise requires direct status and Stop before the proxied 4 s
status expiry. Both need deterministic clock control, not merely larger outer
guards. They are absent from this checkout and remain blocked by the base
mismatch; do not claim them fixed by widening other harness guards.

Other tight nominal margins include 6 s telemetry assertions versus 4 s
status deadlines (2 s), websocket history entry at 4 s versus the same 4 s
expiry (zero), and a 2 s slicer startup guard versus a 1 s child timeout
(1 s). Event waits still have scheduler-dependent watchdogs. Lower-bound
elapsed assertions and deliberate sleeps are included for audit completeness.

| Source and line | Test or helper | Temporal expression (original) |
|---|---|---|
| `crates/dutchman-print/tests/bambu.rs:510` | `report` | `tokio::time::timeout(std::time::Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/bambu.rs:515` | `report` | `tokio::time::sleep(std::time::Duration::from_millis(10)).await;` |
| `crates/dutchman-print/tests/bambu.rs:652` | `lost_start_reply_reconciles_without_resending` | `tokio::time::timeout(std::time::Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/bambu.rs:964` | `commands_wait_for_later_reports_without_resending` | `tokio::time::timeout(std::time::Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/bambu.rs:1018` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/bambu.rs:1032` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/bambu.rs:1052` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), backend.cancel("one"))` |
| `crates/dutchman-print/tests/bambu.rs:1060` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), start)` |
| `crates/dutchman-print/tests/bambu.rs:1073` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), start)` |
| `crates/dutchman-print/tests/bambu.rs:1109` | `stop_overtakes_pause_and_resume_polls` | `timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/bambu.rs:1120` | `stop_overtakes_pause_and_resume_polls` | `timeout(` |
| `crates/dutchman-print/tests/bambu.rs:1121` | `stop_overtakes_pause_and_resume_polls` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/bambu.rs:1136` | `stop_overtakes_pause_and_resume_polls` | `timeout(Duration::from_secs(30), command)` |
| `crates/dutchman-print/tests/bambu.rs:1211` | `cleanup_cancelled_failed_and_uploaded_ready_files` | `tokio::time::timeout(` |
| `crates/dutchman-print/tests/bambu.rs:1212` | `cleanup_cancelled_failed_and_uploaded_ready_files` | `std::time::Duration::from_secs(30),` |
| `crates/dutchman-print/tests/bambu.rs:1417` | `live_job` | `began.elapsed() < std::time::Duration::from_secs(30),` |
| `crates/dutchman-print/tests/bambu.rs:1420` | `live_job` | `tokio::time::sleep(std::time::Duration::from_millis(50)).await;` |
| `crates/dutchman-print/tests/bambu.rs:1449` | `safety_stop_precedes_held_bambu_start_pause_and_resume_replies` | `timeout(Duration::from_secs(30), c.fake.entered.notified())` |
| `crates/dutchman-print/tests/bambu.rs:1453` | `safety_stop_precedes_held_bambu_start_pause_and_resume_replies` | `timeout(` |
| `crates/dutchman-print/tests/bambu.rs:1454` | `safety_stop_precedes_held_bambu_start_pause_and_resume_replies` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/bambu.rs:1477` | `safety_stop_precedes_held_bambu_start_pause_and_resume_replies` | `timeout(Duration::from_secs(30), held)` |
| `crates/dutchman-print/tests/bambu.rs:1524` | `two_failed_monitor_reconnects_do_not_replay_start_or_block_confirmed_stop` | `tokio::time::timeout(std::time::Duration::from_secs(60), async {` |
| `crates/dutchman-print/tests/bambu.rs:1526` | `two_failed_monitor_reconnects_do_not_replay_start_or_block_confirmed_stop` | `tokio::time::sleep(std::time::Duration::from_millis(10)).await;` |
| `crates/dutchman-print/tests/bambu.rs:1529` | `two_failed_monitor_reconnects_do_not_replay_start_or_block_confirmed_stop` | `tokio::time::sleep(std::time::Duration::from_millis(10)).await;` |
| `crates/dutchman-print/tests/check.rs:193` | `http_check_names_login_html_wrong_kind_and_stalled_reply_without_writes` | `let deadline = Instant::now() + Duration::from_secs(30);` |
| `crates/dutchman-print/tests/check.rs:195` | `http_check_names_login_html_wrong_kind_and_stalled_reply_without_writes` | `while requests.len() < 2 && Instant::now() < deadline {` |
| `crates/dutchman-print/tests/check.rs:199` | `http_check_names_login_html_wrong_kind_and_stalled_reply_without_writes` | `std::thread::sleep(Duration::from_millis(10));` |
| `crates/dutchman-print/tests/check.rs:204` | `http_check_names_login_html_wrong_kind_and_stalled_reply_without_writes` | `stream.set_read_timeout(Some(Duration::from_secs(12))).unwrap();` |
| `crates/dutchman-print/tests/cli_coverage.rs:112` | `servers_authenticate_and_release_their_locks_on_termination` | `let deadline = Instant::now() + Duration::from_secs(30);` |
| `crates/dutchman-print/tests/cli_coverage.rs:118` | `servers_authenticate_and_release_their_locks_on_termination` | `if Instant::now() >= deadline {` |
| `crates/dutchman-print/tests/cli_coverage.rs:123` | `servers_authenticate_and_release_their_locks_on_termination` | `tokio::time::sleep(Duration::from_millis(20)).await;` |
| `crates/dutchman-print/tests/cli_coverage.rs:141` | `servers_authenticate_and_release_their_locks_on_termination` | `let deadline = Instant::now() + Duration::from_secs(30);` |
| `crates/dutchman-print/tests/cli_coverage.rs:147` | `servers_authenticate_and_release_their_locks_on_termination` | `if Instant::now() >= deadline {` |
| `crates/dutchman-print/tests/cli_coverage.rs:152` | `servers_authenticate_and_release_their_locks_on_termination` | `tokio::time::sleep(Duration::from_millis(20)).await;` |
| `crates/dutchman-print/tests/cli_coverage.rs:161` | `request` | `tokio::time::timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/cli_paths.rs:208` | `an_open_server_warns_and_stops_cleanly_on_interrupt` | `.set_read_timeout(Some(std::time::Duration::from_secs(30)))` |
| `crates/dutchman-print/tests/cli_paths.rs:221` | `an_open_server_warns_and_stops_cleanly_on_interrupt` | `let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);` |
| `crates/dutchman-print/tests/cli_paths.rs:226` | `an_open_server_warns_and_stops_cleanly_on_interrupt` | `if std::time::Instant::now() >= deadline {` |
| `crates/dutchman-print/tests/cli_paths.rs:231` | `an_open_server_warns_and_stops_cleanly_on_interrupt` | `std::thread::sleep(std::time::Duration::from_millis(20));` |
| `crates/dutchman-print/tests/cli_paths.rs:886` | `interrupting_print_ends_everything_the_slicer_started` | `assert!(begun.elapsed() < std::time::Duration::from_secs(30));` |
| `crates/dutchman-print/tests/cli_paths.rs:887` | `interrupting_print_ends_everything_the_slicer_started` | `std::thread::sleep(std::time::Duration::from_millis(10));` |
| `crates/dutchman-print/tests/cli_paths.rs:895` | `interrupting_print_ends_everything_the_slicer_started` | `std::thread::sleep(std::time::Duration::from_secs(4));` |
| `crates/dutchman-print/tests/disk_recovery.rs:68` | `recover` | `assert!(began.elapsed() < Duration::from_secs(20));` |
| `crates/dutchman-print/tests/disk_recovery.rs:162` | `moonraker_fifo` | `tokio::time::sleep(Duration::from_millis(100)).await;` |
| `crates/dutchman-print/tests/disk_recovery.rs:168` | `moonraker_fifo` | `tokio::time::timeout(Duration::from_secs(20), async {` |
| `crates/dutchman-print/tests/disk_recovery.rs:192` | `moonraker_fifo` | `assert!(began.elapsed() < Duration::from_secs(20), "{file}");` |
| `crates/dutchman-print/tests/duet.rs:94` | `session_password_errors_and_reconnect_after_401` | `while begin.elapsed() < Duration::from_millis(5) {` |
| `crates/dutchman-print/tests/duet.rs:489` | `stop_overtakes_a_pending_pause_of_the_tracked_job` | `timeout(Duration::from_secs(30), f.shared.polled.notified())` |
| `crates/dutchman-print/tests/duet.rs:507` | `stop_overtakes_a_pending_pause_of_the_tracked_job` | `timeout(Duration::from_secs(30), f.shared.polled.notified())` |
| `crates/dutchman-print/tests/duet.rs:512` | `stop_overtakes_a_pending_pause_of_the_tracked_job` | `timeout(Duration::from_secs(30), stop)` |
| `crates/dutchman-print/tests/duet.rs:520` | `stop_overtakes_a_pending_pause_of_the_tracked_job` | `let paused = timeout(Duration::from_secs(30), pause)` |
| `crates/dutchman-print/tests/duet.rs:840` | `shutdown_deadline_covers_a_printer_that_never_replies` | `async fn shutdown_deadline_covers_a_printer_that_never_replies() {` |
| `crates/dutchman-print/tests/duet.rs:847` | `shutdown_deadline_covers_a_printer_that_never_replies` | `assert!(started.elapsed() < Duration::from_secs(10));` |
| `crates/dutchman-print/tests/duet.rs:852` | `shutdown_of_unreachable_printer_finishes_within_deadline` | `async fn shutdown_of_unreachable_printer_finishes_within_deadline() {` |
| `crates/dutchman-print/tests/duet.rs:859` | `shutdown_of_unreachable_printer_finishes_within_deadline` | `assert!(started.elapsed() < Duration::from_secs(10));` |
| `crates/dutchman-print/tests/duet.rs:872` | `shutdown_does_not_wait_for_an_outstanding_status_poll` | `timeout(Duration::from_secs(30), f.shared.entered.notified())` |
| `crates/dutchman-print/tests/duet.rs:875` | `shutdown_does_not_wait_for_an_outstanding_status_poll` | `timeout(Duration::from_secs(30), backend.shutdown())` |
| `crates/dutchman-print/tests/duet.rs:921` | `cli_saves_state_and_keeps_lock_until_disconnect_finishes` | `timeout(Duration::from_secs(30), f.shared.entered.notified())` |
| `crates/dutchman-print/tests/duet.rs:936` | `cli_saves_state_and_keeps_lock_until_disconnect_finishes` | `let second = timeout(Duration::from_secs(30), command.output())` |
| `crates/dutchman-print/tests/duet.rs:966` | `cli_saves_state_and_keeps_lock_until_disconnect_finishes` | `let stop = timeout(` |
| `crates/dutchman-print/tests/duet.rs:967` | `cli_saves_state_and_keeps_lock_until_disconnect_finishes` | `Duration::from_secs(60),` |
| `crates/dutchman-print/tests/duet.rs:1366` | `late_replies_from_an_old_session_leave_the_new_one_alone` | `timeout(Duration::from_secs(30), f.shared.entered.notified())` |
| `crates/dutchman-print/tests/duet.rs:1468` | `slow_status_and_incomplete_machine_identity_are_refused` | `f.shared.machine.lock().await.model_delay = Duration::from_millis(1500);` |
| `crates/dutchman-print/tests/duet.rs:1497` | `stalled_upload_is_unavailable` | `let result = timeout(` |
| `crates/dutchman-print/tests/duet.rs:1498` | `stalled_upload_is_unavailable` | `Duration::from_secs(180),` |
| `crates/dutchman-print/tests/duet.rs:1504` | `stalled_upload_is_unavailable` | `assert!(begin.elapsed() >= Duration::from_secs(30));` |
| `crates/dutchman-print/tests/duet.rs:1569` | `stalled_start_reply_is_refused_exactly_and_never_repeated` | `// Each case owns its loopback server and state; overlap the real deadlines.` |
| `crates/dutchman-print/tests/duet.rs:1576` | `stalled_start_reply_is_refused_exactly_and_never_repeated` | `let result = tokio::time::timeout(std::time::Duration::from_secs(60), b.start("one"))` |
| `crates/dutchman-print/tests/duet.rs:1612` | `stop_precedes_held_duet_start_pause_and_resume_replies` | `timeout(Duration::from_secs(30), f.shared.entered.notified())` |
| `crates/dutchman-print/tests/duet.rs:1617` | `stop_precedes_held_duet_start_pause_and_resume_replies` | `timeout(` |
| `crates/dutchman-print/tests/duet.rs:1618` | `stop_precedes_held_duet_start_pause_and_resume_replies` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/duet.rs:1640` | `stop_precedes_held_duet_start_pause_and_resume_replies` | `timeout(Duration::from_secs(30), held)` |
| `crates/dutchman-print/tests/duet.rs:1684` | `certificate_failure_detail` | `let output = tokio::time::timeout(` |
| `crates/dutchman-print/tests/duet.rs:1685` | `certificate_failure_detail` | `std::time::Duration::from_secs(60),` |
| `crates/dutchman-print/tests/duet_sbc.rs:191` | `password_header_expiry_status_and_disconnect` | `tokio::time::timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/duet_sbc.rs:548` | `cancel_during_upload_cancels_the_same_eventual_start` | `tokio::time::timeout(Duration::from_secs(30), f.shared.entered.notified())` |
| `crates/dutchman-print/tests/duet_sbc.rs:557` | `cancel_during_upload_cancels_the_same_eventual_start` | `tokio::time::timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/duet_sbc.rs:578` | `cancel_during_upload_cancels_the_same_eventual_start` | `let (status, value) = tokio::time::timeout(Duration::from_secs(30), cancel)` |
| `crates/dutchman-print/tests/duet_sbc.rs:584` | `cancel_during_upload_cancels_the_same_eventual_start` | `let _ = tokio::time::timeout(Duration::from_secs(30), start)` |
| `crates/dutchman-print/tests/duet_sbc.rs:705` | `shutdown_releases_the_session_once_without_machine_actions` | `tokio::time::sleep(Duration::from_millis(200)).await;` |
| `crates/dutchman-print/tests/duet_sbc.rs:804` | `stalled_start_reply_is_refused_exactly_and_never_repeated` | `// Each case owns its loopback server and state; overlap the real deadlines.` |
| `crates/dutchman-print/tests/duet_sbc.rs:810` | `stalled_start_reply_is_refused_exactly_and_never_repeated` | `let (status, value) = tokio::time::timeout(Duration::from_secs(60), api.action("start"))` |
| `crates/dutchman-print/tests/duet_sbc.rs:851` | `stop_precedes_held_duet_sbc_start_pause_and_resume_replies` | `timeout(Duration::from_secs(30), f.shared.entered.notified())` |
| `crates/dutchman-print/tests/duet_sbc.rs:856` | `stop_precedes_held_duet_sbc_start_pause_and_resume_replies` | `timeout(` |
| `crates/dutchman-print/tests/duet_sbc.rs:857` | `stop_precedes_held_duet_sbc_start_pause_and_resume_replies` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/duet_sbc.rs:879` | `stop_precedes_held_duet_sbc_start_pause_and_resume_replies` | `timeout(Duration::from_secs(30), held)` |
| `crates/dutchman-print/tests/elegoo_sdcp.rs:23` | `quick` | `fresh: Duration::from_secs(1),` |
| `crates/dutchman-print/tests/elegoo_sdcp.rs:24` | `quick` | `poll: Duration::from_millis(100),` |
| `crates/dutchman-print/tests/elegoo_sdcp.rs:25` | `quick` | `keepalive: Duration::from_millis(50),` |
| `crates/dutchman-print/tests/elegoo_sdcp.rs:26` | `quick` | `silence: Duration::from_secs(5),` |
| `crates/dutchman-print/tests/elegoo_sdcp.rs:27` | `quick` | `backoff: Duration::from_millis(50),` |
| `crates/dutchman-print/tests/elegoo_sdcp.rs:35` | `until` | `tokio::time::timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/elegoo_sdcp.rs:37` | `until` | `tokio::time::sleep(Duration::from_millis(10)).await;` |
| `crates/dutchman-print/tests/helpers/bambu.rs:298` | `wait` | `tokio::time::timeout(std::time::Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/helpers/bambu.rs:300` | `wait` | `tokio::time::sleep(std::time::Duration::from_millis(10)).await;` |
| `crates/dutchman-print/tests/helpers/concurrent.rs:22` | `sent` | `tokio::time::sleep(std::time::Duration::from_millis(150)).await;` |
| `crates/dutchman-print/tests/helpers/controls.rs:137` | `send` | `let response = tokio::time::timeout(` |
| `crates/dutchman-print/tests/helpers/controls.rs:138` | `send` | `std::time::Duration::from_secs(60),` |
| `crates/dutchman-print/tests/helpers/duet.rs:195` | `handle` | `tokio::time::sleep(delay).await;` |
| `crates/dutchman-print/tests/helpers/fake-slicer.rs:20` | `main` | `std::thread::sleep(std::time::Duration::from_secs(3));` |
| `crates/dutchman-print/tests/helpers/ftps.rs:168` | `with_server` | `tokio::time::sleep(std::time::Duration::from_millis(2))` |
| `crates/dutchman-print/tests/helpers/interrupt_cli.py:22` | `module initialization` | `listener.settimeout(30)` |
| `crates/dutchman-print/tests/helpers/interrupt_cli.py:39` | `module initialization` | `+ '    time.sleep(0.05)\n')` |
| `crates/dutchman-print/tests/helpers/interrupt_cli.py:59` | `module initialization` | `deadline = time.monotonic() + 30` |
| `crates/dutchman-print/tests/helpers/interrupt_cli.py:62` | `module initialization` | `connection.settimeout(30)` |
| `crates/dutchman-print/tests/helpers/interrupt_cli.py:74` | `module initialization` | `assert time.monotonic() < deadline, transcript` |
| `crates/dutchman-print/tests/helpers/interrupt_cli.py:80` | `module initialization` | `timeout=30, env=env)` |
| `crates/dutchman-print/tests/helpers/interrupt_cli.py:85` | `module initialization` | `code = child.wait(timeout=15)` |
| `crates/dutchman-print/tests/helpers/interrupt_cli.py:90` | `module initialization` | `connection.settimeout(5)` |
| `crates/dutchman-print/tests/helpers/interrupt_cli.py:98` | `module initialization` | `listener.settimeout(0.2)` |
| `crates/dutchman-print/tests/helpers/interrupt_cli.py:108` | `module initialization` | `capture_output=True, timeout=30, env=env)` |
| `crates/dutchman-print/tests/helpers/interrupt_cli.py:117` | `module initialization` | `child.wait(timeout=15)` |
| `crates/dutchman-print/tests/helpers/interrupt_serve.py:25` | `module initialization` | `+ '    while not (root / "release").read_text() == "go": time.sleep(0.05)\n'` |
| `crates/dutchman-print/tests/helpers/interrupt_serve.py:51` | `wait_for` | `deadline = time.monotonic() + seconds` |
| `crates/dutchman-print/tests/helpers/interrupt_serve.py:53` | `wait_for` | `assert time.monotonic() < deadline, message` |
| `crates/dutchman-print/tests/helpers/interrupt_serve.py:54` | `wait_for` | `time.sleep(0.02)` |
| `crates/dutchman-print/tests/helpers/interrupt_serve.py:58` | `request` | `c = http.client.HTTPConnection('127.0.0.1', port, timeout=10)` |
| `crates/dutchman-print/tests/helpers/interrupt_serve.py:110` | `alive` | `stream = socket.create_connection(('127.0.0.1', port), timeout=10)` |
| `crates/dutchman-print/tests/helpers/interrupt_serve.py:131` | `alive` | `assert child.wait(timeout=15) == 0, 'serve did not exit gracefully'` |
| `crates/dutchman-print/tests/helpers/interrupt_serve.py:135` | `alive` | `stream.settimeout(5)` |
| `crates/dutchman-print/tests/helpers/interrupt_serve.py:156` | `alive` | `assert restarted.wait(timeout=15) == 0` |
| `crates/dutchman-print/tests/helpers/interrupt_serve.py:164` | `alive` | `child.wait(timeout=15)` |
| `crates/dutchman-print/tests/helpers/moonraker.rs:111` | `handle` | `tokio::time::sleep(std::time::Duration::from_millis(150)).await;` |
| `crates/dutchman-print/tests/helpers/proxy_environment.rs:26` | `check_in_child` | `let output = tokio::time::timeout(std::time::Duration::from_secs(90), command.output())` |
| `crates/dutchman-print/tests/helpers/proxy_environment.rs:37` | `check_in_child` | `tokio::time::timeout(std::time::Duration::from_millis(100), proxy.accept())` |
| `crates/dutchman-print/tests/helpers/recovery_service.rs:57` | `start_config` | `let line = tokio::time::timeout(Duration::from_secs(60), rx)` |
| `crates/dutchman-print/tests/helpers/recovery_service.rs:87` | `request_bytes` | `tokio::time::timeout(Duration::from_secs(60), async {` |
| `crates/dutchman-print/tests/helpers/stalled_save.rs:150` | `exercise` | `let (code, body) = tokio::time::timeout(Duration::from_secs(15), send(&app, start))` |
| `crates/dutchman-print/tests/helpers/stalled_save.rs:203` | `exercise` | `tokio::time::sleep(Duration::from_millis(200)).await;` |
| `crates/dutchman-print/tests/helpers/stalled_save.rs:211` | `exercise` | `let (code, body) = tokio::time::timeout(` |
| `crates/dutchman-print/tests/helpers/stalled_save.rs:212` | `exercise` | `Duration::from_secs(15),` |
| `crates/dutchman-print/tests/helpers/stop_then_load.rs:91` | `check` | `tokio::time::timeout(Duration::from_secs(60), async {` |
| `crates/dutchman-print/tests/helpers/stop_then_load.rs:109` | `check` | `tokio::time::sleep(Duration::from_millis(100)).await;` |
| `crates/dutchman-print/tests/helpers/terminal_probe.py:19` | `drive` | `deadline = time.monotonic() + 10` |
| `crates/dutchman-print/tests/helpers/terminal_probe.py:21` | `drive` | `assert time.monotonic() < deadline, transcript` |
| `crates/dutchman-print/tests/helpers/terminal_probe.py:32` | `drive` | `time.sleep(0.1)` |
| `crates/dutchman-print/tests/helpers/terminal_probe.py:36` | `drive` | `output, _ = child.communicate(timeout=10)` |
| `crates/dutchman-print/tests/moonraker.rs:370` | `trusted_clients_may_omit_api_key_and_bad_telemetry_is_bounded` | `assert!(begin.elapsed().as_secs() < 10);` |
| `crates/dutchman-print/tests/moonraker.rs:809` | `background_polling_withdraws_clearance_after_external_history` | `std::time::Duration::from_secs(1),` |
| `crates/dutchman-print/tests/moonraker.rs:810` | `background_polling_withdraws_clearance_after_external_history` | `std::time::Duration::from_secs(60),` |
| `crates/dutchman-print/tests/moonraker.rs:823` | `background_polling_withdraws_clearance_after_external_history` | `tokio::time::timeout(std::time::Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/moonraker.rs:982` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/moonraker.rs:992` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/moonraker.rs:1022` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), backend.cancel("one"))` |
| `crates/dutchman-print/tests/moonraker.rs:1030` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), start)` |
| `crates/dutchman-print/tests/moonraker.rs:1042` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), start)` |
| `crates/dutchman-print/tests/moonraker.rs:1078` | `stop_overtakes_pause_and_resume_polls` | `timeout(Duration::from_secs(30), f.shared.polled.notified())` |
| `crates/dutchman-print/tests/moonraker.rs:1084` | `stop_overtakes_pause_and_resume_polls` | `timeout(` |
| `crates/dutchman-print/tests/moonraker.rs:1085` | `stop_overtakes_pause_and_resume_polls` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/moonraker.rs:1100` | `stop_overtakes_pause_and_resume_polls` | `timeout(Duration::from_secs(30), command)` |
| `crates/dutchman-print/tests/moonraker.rs:1167` | `uploaded_ready_file_is_cleaned_on_cancel_or_forget` | `tokio::time::timeout(` |
| `crates/dutchman-print/tests/moonraker.rs:1168` | `uploaded_ready_file_is_cleaned_on_cancel_or_forget` | `std::time::Duration::from_secs(30),` |
| `crates/dutchman-print/tests/moonraker.rs:1217` | `until` | `tokio::time::timeout(std::time::Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/moonraker.rs:1429` | `websocket_loss_invalidates_a_status_read_waiting_for_http_history` | `tokio::time::timeout(` |
| `crates/dutchman-print/tests/moonraker.rs:1430` | `websocket_loss_invalidates_a_status_read_waiting_for_http_history` | `std::time::Duration::from_secs(30),` |
| `crates/dutchman-print/tests/moonraker.rs:1949` | `stalled_start_reply_is_refused_exactly_and_never_repeated` | `// Each case owns its loopback server and state; overlap the real deadlines.` |
| `crates/dutchman-print/tests/moonraker.rs:1956` | `stalled_start_reply_is_refused_exactly_and_never_repeated` | `let result = tokio::time::timeout(std::time::Duration::from_secs(60), b.start("one"))` |
| `crates/dutchman-print/tests/moonraker.rs:1992` | `stop_precedes_held_moonraker_start_pause_and_resume_replies` | `timeout(Duration::from_secs(30), f.shared.entered.notified())` |
| `crates/dutchman-print/tests/moonraker.rs:1997` | `stop_precedes_held_moonraker_start_pause_and_resume_replies` | `timeout(` |
| `crates/dutchman-print/tests/moonraker.rs:1998` | `stop_precedes_held_moonraker_start_pause_and_resume_replies` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/moonraker.rs:2020` | `stop_precedes_held_moonraker_start_pause_and_resume_replies` | `timeout(Duration::from_secs(30), held)` |
| `crates/dutchman-print/tests/moonraker.rs:2074` | `cancel_precedes_a_held_moonraker_start_reply` | `timeout(Duration::from_secs(30), f.shared.entered.notified())` |
| `crates/dutchman-print/tests/moonraker.rs:2077` | `cancel_precedes_a_held_moonraker_start_reply` | `let cancelled = timeout(Duration::from_secs(30), b.cancel("one"))` |
| `crates/dutchman-print/tests/moonraker.rs:2084` | `cancel_precedes_a_held_moonraker_start_reply` | `let started = timeout(Duration::from_secs(30), start)` |
| `crates/dutchman-print/tests/moonraker.rs:2269` | `eight_mixed_printers_isolate_status_controls_stop_and_history` | `timeout(Duration::from_secs(15), fake.shared.entered.notified())` |
| `crates/dutchman-print/tests/moonraker.rs:2273` | `eight_mixed_printers_isolate_status_controls_stop_and_history` | `timeout(Duration::from_secs(15), slow.shared.entered.notified())` |
| `crates/dutchman-print/tests/moonraker.rs:2278` | `eight_mixed_printers_isolate_status_controls_stop_and_history` | `// This printer answers late but within its status deadline.` |
| `crates/dutchman-print/tests/moonraker.rs:2280` | `eight_mixed_printers_isolate_status_controls_stop_and_history` | `let listed = timeout(Duration::from_secs(15), listing)` |
| `crates/dutchman-print/tests/moonraker.rs:2285` | `eight_mixed_printers_isolate_status_controls_stop_and_history` | `assert!(began.elapsed() < Duration::from_secs(15));` |
| `crates/dutchman-print/tests/moonraker.rs:2311` | `eight_mixed_printers_isolate_status_controls_stop_and_history` | `timeout(Duration::from_secs(15), fake.shared.entered.notified())` |
| `crates/dutchman-print/tests/moonraker.rs:2316` | `eight_mixed_printers_isolate_status_controls_stop_and_history` | `// rather than adding together five independent control deadlines.` |
| `crates/dutchman-print/tests/moonraker.rs:2337` | `eight_mixed_printers_isolate_status_controls_stop_and_history` | `timeout(Duration::from_secs(15), async {` |
| `crates/dutchman-print/tests/moonraker.rs:2362` | `eight_mixed_printers_isolate_status_controls_stop_and_history` | `timeout(Duration::from_secs(15), listing)` |
| `crates/dutchman-print/tests/moonraker.rs:2493` | `cli_stop_beside_service_prepare_start_and_poll` | `timeout(Duration::from_secs(30), f.shared.entered.notified())` |
| `crates/dutchman-print/tests/moonraker.rs:2505` | `cli_stop_beside_service_prepare_start_and_poll` | `let out = timeout(Duration::from_secs(30), child)` |
| `crates/dutchman-print/tests/moonraker.rs:2517` | `cli_stop_beside_service_prepare_start_and_poll` | `timeout(Duration::from_secs(30), held)` |
| `crates/dutchman-print/tests/moonraker.rs:2592` | `service_stop_beside_cli_slicing` | `tokio::time::timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/moonraker.rs:2595` | `service_stop_beside_cli_slicing` | `tokio::time::sleep(Duration::from_millis(20)).await;` |
| `crates/dutchman-print/tests/moonraker.rs:2613` | `service_stop_beside_cli_slicing` | `tokio::time::timeout(` |
| `crates/dutchman-print/tests/moonraker.rs:2614` | `service_stop_beside_cli_slicing` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/moonraker.rs:2627` | `service_stop_beside_cli_slicing` | `assert!(!tokio::time::timeout(Duration::from_secs(30), child.wait())` |
| `crates/dutchman-print/tests/moonraker.rs:2672` | `request` | `tokio::time::timeout(Duration::from_secs(40), async {` |
| `crates/dutchman-print/tests/moonraker.rs:2773` | `drop` | `began.elapsed() < Duration::from_secs(10),` |
| `crates/dutchman-print/tests/moonraker.rs:2776` | `drop` | `tokio::time::sleep(Duration::from_millis(25)).await;` |
| `crates/dutchman-print/tests/moonraker.rs:2852` | `moonraker_and_u1_two_failed_websocket_reconnects_do_not_duplicate_stop` | `tokio::time::timeout(std::time::Duration::from_secs(60), async {` |
| `crates/dutchman-print/tests/moonraker.rs:2858` | `moonraker_and_u1_two_failed_websocket_reconnects_do_not_duplicate_stop` | `tokio::time::sleep(std::time::Duration::from_millis(20)).await;` |
| `crates/dutchman-print/tests/moonraker.rs:2866` | `moonraker_and_u1_two_failed_websocket_reconnects_do_not_duplicate_stop` | `tokio::time::sleep(std::time::Duration::from_millis(20)).await;` |
| `crates/dutchman-print/tests/moonraker.rs:2914` | `page` | `assert!(began.elapsed() < Duration::from_secs(15), "{path}");` |
| `crates/dutchman-print/tests/moonraker.rs:2971` | `page` | `timeout(Duration::from_secs(15), async {` |
| `crates/dutchman-print/tests/moonraker.rs:2990` | `page` | `timeout(` |
| `crates/dutchman-print/tests/moonraker.rs:2991` | `page` | `Duration::from_secs(15),` |
| `crates/dutchman-print/tests/moonraker.rs:2998` | `page` | `timeout(` |
| `crates/dutchman-print/tests/moonraker.rs:2999` | `page` | `Duration::from_secs(40).saturating_sub(began.elapsed()),` |
| `crates/dutchman-print/tests/moonraker.rs:3008` | `page` | `let elapsed = began.elapsed();` |
| `crates/dutchman-print/tests/moonraker.rs:3013` | `page` | `elapsed <= baseline + Duration::from_secs(8),` |
| `crates/dutchman-print/tests/moonraker.rs:3086` | `raw_request` | `tokio::time::timeout(Duration::from_secs(40), async {` |
| `crates/dutchman-print/tests/moonraker.rs:3166` | `launch` | `began.elapsed() < Duration::from_secs(40),` |
| `crates/dutchman-print/tests/moonraker.rs:3169` | `launch` | `tokio::time::sleep(Duration::from_millis(25)).await;` |
| `crates/dutchman-print/tests/moonraker.rs:3234` | `launch` | `tokio::time::timeout(Duration::from_secs(40), f.shared.entered.notified())` |
| `crates/dutchman-print/tests/moonraker.rs:3237` | `launch` | `let out = tokio::time::timeout(` |
| `crates/dutchman-print/tests/moonraker.rs:3238` | `launch` | `Duration::from_secs(40),` |
| `crates/dutchman-print/tests/moonraker.rs:3259` | `launch` | `let response = tokio::time::timeout(Duration::from_secs(40), held)` |
| `crates/dutchman-print/tests/moonraker.rs:3272` | `launch` | `assert!(began.elapsed() < Duration::from_secs(40), "{phase}: {job}");` |
| `crates/dutchman-print/tests/moonraker.rs:3273` | `launch` | `tokio::time::sleep(Duration::from_millis(100)).await;` |
| `crates/dutchman-print/tests/moonraker.rs:3284` | `launch` | `began.elapsed() < Duration::from_secs(40),` |
| `crates/dutchman-print/tests/moonraker.rs:3287` | `launch` | `tokio::time::sleep(Duration::from_millis(100)).await;` |
| `crates/dutchman-print/tests/octoprint.rs:117` | `handle` | `tokio::time::sleep(std::time::Duration::from_millis(150)).await;` |
| `crates/dutchman-print/tests/octoprint.rs:929` | `stale_and_oversized_telemetry_blocks_readiness` | `assert!(began.elapsed() < std::time::Duration::from_secs(10));` |
| `crates/dutchman-print/tests/octoprint.rs:1176` | `background_polling_remembers_activity_after_return_to_idle` | `std::time::Duration::from_secs(1),` |
| `crates/dutchman-print/tests/octoprint.rs:1177` | `background_polling_remembers_activity_after_return_to_idle` | `std::time::Duration::from_secs(60),` |
| `crates/dutchman-print/tests/octoprint.rs:1193` | `background_polling_remembers_activity_after_return_to_idle` | `tokio::time::timeout(std::time::Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/octoprint.rs:1255` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/octoprint.rs:1265` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/octoprint.rs:1295` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), backend.cancel("one"))` |
| `crates/dutchman-print/tests/octoprint.rs:1303` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), start)` |
| `crates/dutchman-print/tests/octoprint.rs:1315` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), start)` |
| `crates/dutchman-print/tests/octoprint.rs:1351` | `stop_overtakes_pause_and_resume_polls` | `timeout(Duration::from_secs(30), f.shared.polled.notified())` |
| `crates/dutchman-print/tests/octoprint.rs:1357` | `stop_overtakes_pause_and_resume_polls` | `timeout(` |
| `crates/dutchman-print/tests/octoprint.rs:1358` | `stop_overtakes_pause_and_resume_polls` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/octoprint.rs:1373` | `stop_overtakes_pause_and_resume_polls` | `timeout(Duration::from_secs(30), command)` |
| `crates/dutchman-print/tests/octoprint.rs:1467` | `uploaded_ready_file_is_cleaned_on_cancel_or_forget` | `tokio::time::timeout(` |
| `crates/dutchman-print/tests/octoprint.rs:1468` | `uploaded_ready_file_is_cleaned_on_cancel_or_forget` | `std::time::Duration::from_secs(30),` |
| `crates/dutchman-print/tests/octoprint.rs:1789` | `stalled_start_reply_is_refused_exactly_and_never_repeated` | `// Each case owns its loopback server and state; overlap the real deadlines.` |
| `crates/dutchman-print/tests/octoprint.rs:1796` | `stalled_start_reply_is_refused_exactly_and_never_repeated` | `let result = tokio::time::timeout(std::time::Duration::from_secs(60), b.start("one"))` |
| `crates/dutchman-print/tests/octoprint.rs:1832` | `stop_precedes_held_octoprint_start_pause_and_resume_replies` | `timeout(Duration::from_secs(30), f.shared.entered.notified())` |
| `crates/dutchman-print/tests/octoprint.rs:1837` | `stop_precedes_held_octoprint_start_pause_and_resume_replies` | `timeout(` |
| `crates/dutchman-print/tests/octoprint.rs:1838` | `stop_precedes_held_octoprint_start_pause_and_resume_replies` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/octoprint.rs:1860` | `stop_precedes_held_octoprint_start_pause_and_resume_replies` | `timeout(Duration::from_secs(30), held)` |
| `crates/dutchman-print/tests/octoprint.rs:2056` | `service_shutdown_preserves_jobs_and_lets_cancel_finish` | `timeout(Duration::from_secs(15), fake.shared.entered.notified())` |
| `crates/dutchman-print/tests/octoprint.rs:2067` | `service_shutdown_preserves_jobs_and_lets_cancel_finish` | `timeout(Duration::from_secs(5), server)` |
| `crates/dutchman-print/tests/octoprint.rs:2083` | `service_shutdown_preserves_jobs_and_lets_cancel_finish` | `timeout(Duration::from_secs(15), socket.read_to_end(&mut response))` |
| `crates/dutchman-print/tests/print.rs:34` | `now` | `Duration::from_secs(self.0.load(Ordering::SeqCst))` |
| `crates/dutchman-print/tests/print.rs:1035` | `interrupted_uploads_cleanup_and_stop_answers_during_slow_upload` | `tokio::time::timeout(Duration::from_secs(30), observed)` |
| `crates/dutchman-print/tests/print.rs:1043` | `interrupted_uploads_cleanup_and_stop_answers_during_slow_upload` | `tokio::time::timeout(Duration::from_secs(30), stop)` |
| `crates/dutchman-print/tests/print.rs:1047` | `interrupted_uploads_cleanup_and_stop_answers_during_slow_upload` | `let (status, _, body) = tokio::time::timeout(Duration::from_secs(30), uploading)` |
| `crates/dutchman-print/tests/print.rs:1313` | `in_flight_limit_and_optional_preview` | `tokio::time::timeout(Duration::from_secs(30), entered.notified())` |
| `crates/dutchman-print/tests/print.rs:1473` | `serve_uses_environment_password_and_private_storage_on_loopback` | `.set_read_timeout(Some(Duration::from_secs(30)))` |
| `crates/dutchman-print/tests/print.rs:2218` | `start` | `tokio::time::timeout(Duration::from_secs(30), gate.release.notified())` |
| `crates/dutchman-print/tests/print.rs:2553` | `farm_queue_in_flight_dispatch_reserves_sensor_ready_printer` | `tokio::time::timeout(Duration::from_secs(30), gate.entered.notified())` |
| `crates/dutchman-print/tests/print.rs:2597` | `farm_queue_in_flight_dispatch_reserves_sensor_ready_printer` | `let (status, _, _) = tokio::time::timeout(Duration::from_secs(30), dispatch)` |
| `crates/dutchman-print/tests/print.rs:5192` | `isolation_case` | `tokio::time::timeout(Duration::from_secs(60), waiting.notified())` |
| `crates/dutchman-print/tests/print.rs:5198` | `isolation_case` | `let stopped = tokio::time::timeout(Duration::from_secs(60), async {` |
| `crates/dutchman-print/tests/print.rs:5214` | `isolation_case` | `tokio::time::timeout(Duration::from_secs(60), task)` |
| `crates/dutchman-print/tests/print.rs:5299` | `disconnected_half_upload_leaves_no_job_or_folder` | `tokio::time::timeout(Duration::from_secs(60), waiting.notified())` |
| `crates/dutchman-print/tests/print.rs:5316` | `disconnected_half_upload_leaves_no_job_or_folder` | `let (status, _, _) = tokio::time::timeout(Duration::from_secs(60), task)` |
| `crates/dutchman-print/tests/print.rs:5353` | `disconnected_half_upload_leaves_no_job_or_folder` | `// finish even when a deadline assertion fails.` |
| `crates/dutchman-print/tests/print.rs:5404` | `slow_saves_do_not_delay_stop_or_cancel` | `let c = tokio::time::timeout(` |
| `crates/dutchman-print/tests/print.rs:5405` | `slow_saves_do_not_delay_stop_or_cancel` | `Duration::from_secs(4),` |
| `crates/dutchman-print/tests/print.rs:5426` | `slow_saves_do_not_delay_stop_or_cancel` | `let reply = tokio::time::timeout(` |
| `crates/dutchman-print/tests/print.rs:5427` | `slow_saves_do_not_delay_stop_or_cancel` | `Duration::from_secs(4),` |
| `crates/dutchman-print/tests/print.rs:5441` | `slow_saves_do_not_delay_stop_or_cancel` | `let (status, _, body) = tokio::time::timeout(` |
| `crates/dutchman-print/tests/print.rs:5442` | `slow_saves_do_not_delay_stop_or_cancel` | `Duration::from_secs(4),` |
| `crates/dutchman-print/tests/print.rs:5483` | `another_actions_stuck_save_does_not_block_stop` | `tokio::time::sleep(Duration::from_millis(200)).await;` |
| `crates/dutchman-print/tests/print.rs:5485` | `another_actions_stuck_save_does_not_block_stop` | `tokio::time::timeout(Duration::from_secs(20), async {` |
| `crates/dutchman-print/tests/print.rs:5538` | `queue_removal_reopens_one_place_for_concurrent_adds` | `let (a, b) = tokio::time::timeout(Duration::from_secs(60), async {` |
| `crates/dutchman-print/tests/print.rs:5574` | `queue_at_capacity_allows_stop_and_cancel` | `tokio::time::timeout(Duration::from_secs(60), async {` |
| `crates/dutchman-print/tests/prusalink.rs:159` | `handle` | `tokio::time::sleep(std::time::Duration::from_millis(150)).await;` |
| `crates/dutchman-print/tests/prusalink.rs:1132` | `now` | `std::time::Duration::from_secs(self.0.load(std::sync::atomic::Ordering::SeqCst))` |
| `crates/dutchman-print/tests/prusalink.rs:1142` | `clearance_expires_and_failed_late_or_changed_reads_withdraw_it` | `std::time::Duration::from_secs(5),` |
| `crates/dutchman-print/tests/prusalink.rs:1143` | `clearance_expires_and_failed_late_or_changed_reads_withdraw_it` | `std::time::Duration::from_secs(60),` |
| `crates/dutchman-print/tests/prusalink.rs:1185` | `monitor_sees_activity_between_client_reads_and_stops_without_clearance` | `std::time::Duration::from_secs(2),` |
| `crates/dutchman-print/tests/prusalink.rs:1186` | `monitor_sees_activity_between_client_reads_and_stops_without_clearance` | `std::time::Duration::from_secs(60),` |
| `crates/dutchman-print/tests/prusalink.rs:1192` | `monitor_sees_activity_between_client_reads_and_stops_without_clearance` | `tokio::time::sleep(std::time::Duration::from_millis(2300)).await;` |
| `crates/dutchman-print/tests/prusalink.rs:1196` | `monitor_sees_activity_between_client_reads_and_stops_without_clearance` | `tokio::time::sleep(std::time::Duration::from_millis(2200)).await;` |
| `crates/dutchman-print/tests/prusalink.rs:1457` | `stalled_upload_is_deleted_and_never_started` | `let result = tokio::time::timeout(std::time::Duration::from_secs(75), b.start("one"))` |
| `crates/dutchman-print/tests/prusalink.rs:1483` | `status_remains_bounded_while_an_upload_holds_the_job_lock` | `let (single, fleet) = tokio::time::timeout(std::time::Duration::from_secs(30), reads)` |
| `crates/dutchman-print/tests/prusalink.rs:1529` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/prusalink.rs:1539` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/prusalink.rs:1569` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), backend.cancel("one"))` |
| `crates/dutchman-print/tests/prusalink.rs:1577` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), start)` |
| `crates/dutchman-print/tests/prusalink.rs:1589` | `independent_printers_and_stop_during_start_poll` | `timeout(Duration::from_secs(30), start)` |
| `crates/dutchman-print/tests/prusalink.rs:1625` | `stop_overtakes_pause_and_resume_polls` | `timeout(Duration::from_secs(30), f.shared.polled.notified())` |
| `crates/dutchman-print/tests/prusalink.rs:1631` | `stop_overtakes_pause_and_resume_polls` | `timeout(` |
| `crates/dutchman-print/tests/prusalink.rs:1632` | `stop_overtakes_pause_and_resume_polls` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/prusalink.rs:1647` | `stop_overtakes_pause_and_resume_polls` | `timeout(Duration::from_secs(30), command)` |
| `crates/dutchman-print/tests/prusalink.rs:2168` | `stalled_start_reply_is_refused_exactly_and_never_repeated` | `// Each case owns its loopback server and state; overlap the real deadlines.` |
| `crates/dutchman-print/tests/prusalink.rs:2175` | `stalled_start_reply_is_refused_exactly_and_never_repeated` | `let result = tokio::time::timeout(std::time::Duration::from_secs(60), b.start("one"))` |
| `crates/dutchman-print/tests/prusalink.rs:2194` | `live_job` | `began.elapsed() < std::time::Duration::from_secs(30),` |
| `crates/dutchman-print/tests/prusalink.rs:2197` | `live_job` | `tokio::time::sleep(std::time::Duration::from_millis(50)).await;` |
| `crates/dutchman-print/tests/prusalink.rs:2227` | `stop_precedes_held_prusalink_start_pause_and_resume_replies` | `timeout(Duration::from_secs(30), f.shared.entered.notified())` |
| `crates/dutchman-print/tests/prusalink.rs:2232` | `stop_precedes_held_prusalink_start_pause_and_resume_replies` | `timeout(` |
| `crates/dutchman-print/tests/prusalink.rs:2233` | `stop_precedes_held_prusalink_start_pause_and_resume_replies` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/prusalink.rs:2258` | `stop_precedes_held_prusalink_start_pause_and_resume_replies` | `timeout(Duration::from_secs(30), held)` |
| `crates/dutchman-print/tests/prusalink.rs:2431` | `proxy_failures_ignore_no_proxy_and_leave_direct_stop_available` | `let output = timeout(Duration::from_secs(90), command.output())` |
| `crates/dutchman-print/tests/prusalink.rs:2507` | `proxy_failures_ignore_no_proxy_and_leave_direct_stop_available` | `let _ = timeout(Duration::from_secs(10), socket.read_to_end(&mut drain)).await;` |
| `crates/dutchman-print/tests/prusalink.rs:2510` | `proxy_failures_ignore_no_proxy_and_leave_direct_stop_available` | `let _ = timeout(Duration::from_secs(10), socket.read(&mut byte)).await;` |
| `crates/dutchman-print/tests/prusalink.rs:2525` | `proxy_failures_ignore_no_proxy_and_leave_direct_stop_available` | `timeout(Duration::from_secs(30), accepted)` |
| `crates/dutchman-print/tests/prusalink.rs:2530` | `proxy_failures_ignore_no_proxy_and_leave_direct_stop_available` | `let stopped = timeout(` |
| `crates/dutchman-print/tests/prusalink.rs:2531` | `proxy_failures_ignore_no_proxy_and_leave_direct_stop_available` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/prusalink.rs:2555` | `proxy_failures_ignore_no_proxy_and_leave_direct_stop_available` | `let offline = timeout(Duration::from_secs(30), poll)` |
| `crates/dutchman-print/tests/queue_cli.rs:43` | `exchange` | `.set_read_timeout(Some(std::time::Duration::from_secs(30)))` |
| `crates/dutchman-print/tests/queue_cli.rs:264` | `transport_failures_have_specific_messages` | `.set_read_timeout(Some(std::time::Duration::from_secs(30)))` |
| `crates/dutchman-print/tests/queue_cli.rs:300` | `password_is_encoded_in_authorization_header` | `.set_read_timeout(Some(std::time::Duration::from_secs(30)))` |
| `crates/dutchman-print/tests/repetier.rs:923` | `stalled_start_reply_is_refused_exactly_and_never_repeated` | `// Each case owns its loopback server and state; overlap the real deadlines.` |
| `crates/dutchman-print/tests/repetier.rs:930` | `stalled_start_reply_is_refused_exactly_and_never_repeated` | `let (code, body) = tokio::time::timeout(` |
| `crates/dutchman-print/tests/repetier.rs:931` | `stalled_start_reply_is_refused_exactly_and_never_repeated` | `std::time::Duration::from_secs(60),` |
| `crates/dutchman-print/tests/secret_redaction.rs:70` | `new` | `tokio::time::timeout(std::time::Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/slicer.rs:185` | `timeout_and_drop_kill_the_child` | `tokio::time::timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/slicer.rs:187` | `timeout_and_drop_kill_the_child` | `tokio::time::sleep(Duration::from_millis(10)).await;` |
| `crates/dutchman-print/tests/slicer.rs:199` | `timeout_and_drop_kill_the_child` | `tokio::time::sleep(Duration::from_millis(3200)).await;` |
| `crates/dutchman-print/tests/slicer.rs:551` | `missing_truncated_and_oversized_outputs_are_bounded` | `let error = tokio::time::timeout(` |
| `crates/dutchman-print/tests/slicer.rs:552` | `missing_truncated_and_oversized_outputs_are_bounded` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/slicer.rs:663` | `stop_on_another_printer_answers_while_slicing` | `tokio::time::timeout(Duration::from_secs(10), async {` |
| `crates/dutchman-print/tests/slicer.rs:665` | `stop_on_another_printer_answers_while_slicing` | `tokio::time::sleep(Duration::from_millis(10)).await;` |
| `crates/dutchman-print/tests/slicer.rs:670` | `stop_on_another_printer_answers_while_slicing` | `tokio::time::timeout(` |
| `crates/dutchman-print/tests/slicer.rs:671` | `stop_on_another_printer_answers_while_slicing` | `Duration::from_secs(10),` |
| `crates/dutchman-print/tests/slicer.rs:700` | `inherited_child_pipes_do_not_extend_the_time_limit` | `let error = tokio::time::timeout(` |
| `crates/dutchman-print/tests/slicer.rs:701` | `inherited_child_pipes_do_not_extend_the_time_limit` | `Duration::from_secs(10),` |
| `crates/dutchman-print/tests/snapmaker.rs:33` | `until` | `tokio::time::timeout(Duration::from_secs(30), async {` |
| `crates/dutchman-print/tests/snapmaker.rs:35` | `until` | `tokio::time::sleep(Duration::from_millis(10)).await;` |
| `crates/dutchman-print/tests/snapmaker.rs:387` | `quick_j1` | `fresh: Duration::from_millis(500),` |
| `crates/dutchman-print/tests/snapmaker.rs:388` | `quick_j1` | `poll: Duration::from_millis(100),` |
| `crates/dutchman-print/tests/snapmaker.rs:389` | `quick_j1` | `reply: Duration::from_millis(300),` |
| `crates/dutchman-print/tests/snapmaker.rs:390` | `quick_j1` | `connect: Duration::from_secs(2),` |
| `crates/dutchman-print/tests/snapmaker.rs:391` | `quick_j1` | `backoff: Duration::from_millis(50),` |
| `crates/dutchman-print/tests/snapmaker.rs:612` | `quick_2` | `pair: Duration::from_millis(600),` |
| `crates/dutchman-print/tests/snapmaker.rs:613` | `quick_2` | `settle: Duration::from_millis(50),` |
| `crates/dutchman-print/tests/snapmaker.rs:614` | `quick_2` | `poll: Duration::from_millis(50),` |
| `crates/dutchman-print/tests/snapmaker.rs:615` | `quick_2` | `fresh: Duration::from_millis(500),` |
| `crates/dutchman-print/tests/snapmaker.rs:616` | `quick_2` | `request: Duration::from_secs(2),` |
| `crates/dutchman-print/tests/snapmaker.rs:617` | `quick_2` | `retry: Duration::from_millis(50),` |
| `crates/dutchman-print/tests/snapmaker.rs:712` | `http_pairing_waits_for_the_touchscreen_and_times_out` | `timing.retry = Duration::from_secs(3600);` |
| `crates/dutchman-print/tests/snapmaker.rs:729` | `http_pairing_waits_for_the_touchscreen_and_times_out` | `// Approval after the deadline is not taken as a connection, and there is no retry` |
| `crates/dutchman-print/tests/snapmaker.rs:754` | `http_token_refused_until_approval_is_released_on_timeout` | `async fn http_token_refused_until_approval_is_released_on_timeout() {` |
| `crates/dutchman-print/tests/snapmaker.rs:758` | `http_token_refused_until_approval_is_released_on_timeout` | `timing.retry = Duration::from_secs(3600);` |
| `crates/dutchman-print/tests/snapmaker_u1.rs:472` | `stop_overtakes_u1_pause_and_resume_polls` | `timeout(Duration::from_secs(30), f.shared.polled.notified())` |
| `crates/dutchman-print/tests/snapmaker_u1.rs:478` | `stop_overtakes_u1_pause_and_resume_polls` | `timeout(` |
| `crates/dutchman-print/tests/snapmaker_u1.rs:479` | `stop_overtakes_u1_pause_and_resume_polls` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/snapmaker_u1.rs:494` | `stop_overtakes_u1_pause_and_resume_polls` | `timeout(Duration::from_secs(30), command)` |
| `crates/dutchman-print/tests/snapmaker_u1.rs:568` | `stop_precedes_held_u1_start_pause_and_resume_replies` | `timeout(Duration::from_secs(30), f.shared.entered.notified())` |
| `crates/dutchman-print/tests/snapmaker_u1.rs:573` | `stop_precedes_held_u1_start_pause_and_resume_replies` | `timeout(` |
| `crates/dutchman-print/tests/snapmaker_u1.rs:574` | `stop_precedes_held_u1_start_pause_and_resume_replies` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/snapmaker_u1.rs:596` | `stop_precedes_held_u1_start_pause_and_resume_replies` | `timeout(Duration::from_secs(30), held)` |
| `crates/dutchman-print/tests/stalled_server.rs:21` | `status_budget` | `Duration::from_secs(if cfg!(windows) { 12 } else { 6 })` |
| `crates/dutchman-print/tests/stalled_server.rs:123` | `drop` | `tokio::time::timeout(status_budget(), async {` |
| `crates/dutchman-print/tests/stalled_server.rs:153` | `drop` | `assert!(started.elapsed() <= status_budget());` |
| `crates/dutchman-print/tests/stalled_server.rs:155` | `drop` | `started.elapsed() >= Duration::from_secs(2),` |
| `crates/dutchman-print/tests/stalled_server.rs:270` | `drop` | `let budget = Duration::from_secs(seconds * if cfg!(windows) { 3 } else { 2 });` |
| `crates/dutchman-print/tests/stalled_server.rs:272` | `drop` | `let result = tokio::time::timeout(budget, async {` |
| `crates/dutchman-print/tests/stalled_server.rs:316` | `drop` | `assert!(started.elapsed() >= Duration::from_secs(seconds));` |
| `crates/dutchman-print/tests/stalled_server.rs:359` | `mqtt_command` | `let result = tokio::time::timeout(` |
| `crates/dutchman-print/tests/stalled_server.rs:360` | `mqtt_command` | `Duration::from_secs(30),` |
| `crates/dutchman-print/tests/stalled_server.rs:372` | `mqtt_command` | `assert!(started.elapsed() >= Duration::from_secs(10));` |
| `crates/dutchman-print/tests/stalled_server.rs:383` | `sdcp_command` | `let result = tokio::time::timeout(Duration::from_secs(45), c.stop("task", "part.ctb"))` |
