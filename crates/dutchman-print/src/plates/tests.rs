use super::*;
use std::io::{Read, Write};

fn bed(w: f64, d: f64) -> Bed {
    Bed {
        rectangle: [0., 0., w, d],
        height: 250.,
        keep_out: vec![],
    }
}
fn rectangle(w: f64, d: f64) -> Model {
    Model {
        name: "Synthetic & clip".into(),
        bounds: Bounds {
            low: [0., 0., 0.],
            high: [w, d, 10.],
        },
        footprint: vec![[0., 0.], [w, 0.], [w, d], [0., d]],
        resources: vec![],
        items: vec![],
    }
}
fn assert_safe(layout: &Layout, bed: &Bed, s: &Settings) {
    let [l, f, r, b] = bed.rectangle;
    for (i, p) in layout.placements.iter().enumerate() {
        let [x, y, xr, yb] = p.rectangle;
        assert!(
            x >= l + s.margin && y >= f + s.margin && xr <= r - s.margin && yb <= b - s.margin,
            "{p:?}"
        );
        for q in layout.placements.iter().skip(i + 1) {
            assert!(
                !packing::overlaps(p.rectangle, q.rectangle, s.spacing),
                "{p:?} {q:?}"
            );
        }
        for k in &bed.keep_out {
            assert!(!packing::overlaps(p.rectangle, *k, s.spacing));
        }
    }
}
#[test]
fn random_fixed_seed_layouts_stay_inside_and_apart() {
    let mut seed = 0x1234abcdu64;
    for _ in 0..100 {
        let mut models = vec![];
        for _ in 0..6 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let w = 5. + ((seed >> 32) % 20) as f64;
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let d = 5. + ((seed >> 32) % 20) as f64;
            models.push(rectangle(w, d));
        }
        let mut bed = bed(250., 200.);
        bed.rectangle = [-125., -100., 125., 100.];
        bed.keep_out = vec![[-20., -20., 20., 20.]];
        let s = Settings {
            per_plate: 3,
            brim_width: 1.,
            ..Settings::default()
        };
        let a = pack(&models, &bed, &s).unwrap();
        assert_eq!(a.parts, 18);
        assert_safe(&a, &bed, &s);
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&pack(&models, &bed, &s).unwrap()).unwrap()
        );
    }
}
#[test]
fn preview_shows_the_front_of_the_bed_at_the_bottom() {
    let temp = tempfile::tempdir().unwrap();
    let mut b = bed(30., 100.);
    b.keep_out.push([0., 0., 30., 10.]);
    let models = [rectangle(20., 20.)];
    let layout = pack(&models, &b, &Settings::default()).unwrap();
    let svg = temp.path().join("plate.svg");
    preview(&svg, &models, &layout).unwrap();
    let text = std::fs::read_to_string(svg).unwrap();
    // SVG's Y grows downward, so an area at the front edge ends at the bottom, Y 100.
    assert!(
        text.contains("<rect x=\"0\" y=\"90\" width=\"30\" height=\"10\" fill=\"#fcc\""),
        "{text}"
    );
    assert!(text.contains("5,88 25,88 25,68 5,68"), "{text}");
}
#[test]
fn quarter_turn_keep_out_and_exact_fit() {
    let s = Settings {
        margin: 0.,
        spacing: 0.,
        ..Settings::default()
    };
    let m = rectangle(20., 10.);
    let a = pack(&[m], &bed(10., 20.), &s).unwrap();
    assert_eq!(a.placements[0].quarter_turns, 1);
    assert!(pack(&[rectangle(10., 20.)], &bed(10., 20.), &s).is_ok());
    assert!(pack(&[rectangle(10.000001, 20.000001)], &bed(10., 20.), &s).is_err());
    let mut b = bed(30., 20.);
    b.keep_out.push([0., 0., 20., 20.]);
    let a = pack(&[rectangle(10., 20.)], &b, &s).unwrap();
    assert_eq!(a.placements[0].rectangle, [20., 0., 30., 20.]);
    assert_safe(&a, &b, &s);
    assert!(pack(&[rectangle(10., 20.00001)], &b, &s).is_err());
}
#[test]
fn two_hundred_and_fill_have_bounded_counts() {
    let s = Settings {
        per_plate: 200,
        margin: 0.,
        spacing: 0.,
        ..Settings::default()
    };
    let b = bed(200., 100.);
    let a = pack(&[rectangle(10., 10.)], &b, &s).unwrap();
    assert_eq!(a.parts, 200);
    assert_safe(&a, &b, &s);
    let s = Settings {
        fill_plate: true,
        per_plate: 1,
        ..s
    };
    let b = bed(50., 20.);
    let a = pack(&[rectangle(10., 10.), rectangle(10., 10.)], &b, &s).unwrap();
    assert_eq!(a.parts, 10);
    assert_safe(&a, &b, &s);
    assert!(pack(
        &[rectangle(1., 1.)],
        &bed(100., 100.),
        &Settings {
            per_plate: 201,
            ..Settings::default()
        }
    )
    .is_err());
}
fn stl(path: &std::path::Path) {
    let mut bytes = vec![0; 80];
    bytes.extend(2u32.to_le_bytes());
    for values in [
        [0f32, 0., 1., -2., -3., -4., 8., -3., -4., 8., 7., 6.],
        [0., 0., 1., -2., -3., -4., 8., 7., 6., -2., 7., 6.],
    ] {
        for v in values {
            bytes.extend(v.to_le_bytes());
        }
        bytes.extend([0, 0]);
    }
    std::fs::write(path, bytes).unwrap();
}
fn archive(path: &std::path::Path, model: &str, extra: Option<(&str, &str)>) {
    let f = std::fs::File::create(path).unwrap();
    let mut z = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default();
    z.start_file("3D/3dmodel.model", opts).unwrap();
    z.write_all(model.as_bytes()).unwrap();
    if let Some((n, t)) = extra {
        z.start_file(n, opts).unwrap();
        z.write_all(t.as_bytes()).unwrap();
    }
    z.finish().unwrap();
}
fn model(unit: &str) -> String {
    format!(
        r##"<model xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:m="http://schemas.microsoft.com/3dmanufacturing/material/2015/02" unit="{unit}"><resources><basematerials id="1"><base name="Blue" displaycolor="#0088FFFF"/></basematerials><m:colorgroup id="4"><m:color color="#FF0000FF"/></m:colorgroup><object id="2" name="Clip &amp; cap" pid="1" pindex="0"><mesh><vertices><vertex x="0" y="0" z="1"/><vertex x="2" y="0" z="1"/><vertex x="0" y="1" z="3"/></vertices><triangles><triangle v1="0" v2="1" v3="2" pid="4" p1="0" p2="0" p3="0"/></triangles></mesh></object><object id="3"><components><component objectid="2" transform="1 0 0 0 1 0 0 0 1 1 2 3"/></components></object></resources><build><item objectid="3" transform="0 1 0 -1 0 0 0 0 1 4 5 6"/></build></model>"##
    )
}
#[test]
fn units_transforms_names_materials_and_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    for (unit, scale) in [
        ("micron", 0.001),
        ("millimeter", 1.),
        ("inch", 25.4),
        ("centimeter", 10.),
        ("foot", 304.8),
        ("meter", 1000.),
    ] {
        let path = temp.path().join(format!("{unit}.3mf"));
        archive(&path, &model(unit), None);
        let m = read(&path).unwrap();
        assert!((m.bounds.low[0] - scale).abs() < 1e-7);
        assert!((m.bounds.low[1] - 6. * scale).abs() < 1e-7);
        assert!((m.bounds.low[2] - 10. * scale).abs() < 1e-7);
    }
    let src = temp.path().join("inch.3mf");
    let (models, layout) = compose(
        &[src],
        &bed(200., 200.),
        &Settings {
            per_plate: 3,
            ..Settings::default()
        },
    )
    .unwrap();
    let out = temp.path().join("plate.3mf");
    write(&out, &models, &layout).unwrap();
    let reread = read(&out).unwrap();
    assert!(reread.bounds.low[2].abs() < 1e-7);
    assert!(reread.bounds.low[0] >= 5.);
    assert!(reread.bounds.high[0] <= 195.);
    crate::upload::check_model(
        crate::upload::ModelKind::ThreeMf,
        &out,
        &temp.path().join("check"),
        crate::StorageConfig::default().zip,
    )
    .unwrap();
    let mut z = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
    let mut xml = String::new();
    z.by_name("3D/3dmodel.model")
        .unwrap()
        .read_to_string(&mut xml)
        .unwrap();
    assert!(xml.contains("Clip &amp; cap"));
    assert!(xml.contains("#0088FFFF"));
    assert!(xml.contains("#FF0000FF"));
    assert_eq!(xml.matches("<vertex ").count(), 3);
    assert_eq!(xml.matches("<item ").count(), 3);
    assert_eq!(writer::part_count(&out), Some(3));
    let svg = temp.path().join("plate.svg");
    preview(&svg, &models, &layout).unwrap();
    assert!(std::fs::read_to_string(svg).unwrap().contains("3 parts"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(out).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
#[test]
fn stl_box_hull_and_two_different_models() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("clip.stl");
    stl(&a);
    let m = read(&a).unwrap();
    assert_eq!(m.bounds.low, [-2., -3., -4.]);
    assert_eq!(m.bounds.high, [8., 7., 6.]);
    assert_eq!(m.footprint.len(), 4);
    let b = temp.path().join("cap.stl");
    stl(&b);
    let (models, layout) = compose(
        &[a, b],
        &bed(100., 100.),
        &Settings {
            per_plate: 2,
            ..Settings::default()
        },
    )
    .unwrap();
    assert_eq!(layout.parts, 4);
    let out = temp.path().join("mixed.3mf");
    write(&out, &models, &layout).unwrap();
    let r = read(&out).unwrap();
    assert_eq!(r.bounds.low[2], 0.);
}
#[test]
fn damaged_sliced_project_unknown_bed_and_hostile_values_are_errors() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("part.3mf");
    for xml in [
        model("cubit"),
        model("millimeter").replace("x=\"2\"", "x=\"NaN\""),
        model("millimeter").replace("objectid=\"2\"", "objectid=\"999\""),
        "<!DOCTYPE bad><model/>".into(),
    ] {
        archive(&path, &xml, None);
        assert!(read(&path).is_err());
    }
    archive(
        &path,
        &model("millimeter"),
        Some(("Metadata/project_settings.config", "{}")),
    );
    assert!(read(&path).unwrap_err().contains("project 3MF"));
    archive(
        &path,
        &model("millimeter"),
        Some(("Metadata/plate_1.gcode", "; synthetic")),
    );
    assert!(read(&path).unwrap_err().contains("Already sliced"));
    assert!(Bed::of(&crate::config::Printer::default())
        .unwrap_err()
        .contains("build_volume"));
    for s in [
        Settings {
            spacing: f64::NAN,
            ..Settings::default()
        },
        Settings {
            brim_width: -1.,
            ..Settings::default()
        },
    ] {
        assert!(pack(&[rectangle(1., 1.)], &bed(100., 100.), &s).is_err());
    }
    assert!(validate_keep_out(&[[10., 0., 1., 2.]]).is_err());
    assert!(validate_keep_out(&vec![[0., 0., 1., 1.]; 65]).is_err());
    let s = Settings {
        per_plate: 1,
        ..Settings::default()
    };
    assert!(pack(&[rectangle(1., 1.)], &bed(1., 1.), &s).is_err());
}
#[test]
fn queue_copies_count_parts_and_require_a_whole_plate() {
    assert_eq!(api::queue_count(None, Some(10)).unwrap(), 1);
    assert_eq!(api::queue_count(Some(30), Some(10)).unwrap(), 3);
    assert!(api::queue_count(Some(11), Some(10)).is_err());
    assert_eq!(api::queue_count(Some(3), None).unwrap(), 3);
}

const FARM: &str = "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example'\nbuild_volume=[200,200,200]\nkeep_out=[[80,80,100,100]]\n";
#[derive(Default)]
struct Clock;
impl crate::simulated::Clock for Clock {
    fn now(&self) -> std::time::Duration {
        std::time::Duration::from_secs(10)
    }
}
async fn send(
    app: &axum::Router,
    request: axum::http::Request<axum::body::Body>,
) -> (axum::http::StatusCode, serde_json::Value) {
    use http_body_util::BodyExt as _;
    use tower::ServiceExt as _;
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        },
    )
}
fn app(data: &std::path::Path) -> axum::Router {
    let backend =
        crate::simulated::Simulated::new(toml::from_str(FARM).unwrap(), std::sync::Arc::new(Clock))
            .unwrap();
    let mut config = crate::ServerConfig::default();
    config.storage.data_dir = data.into();
    config.storage.min_free = 0;
    crate::router(std::sync::Arc::new(backend), config)
}
#[tokio::test]
async fn multi_file_api_counts_parts_and_queue_copies_without_starting() {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let app = app(temp.path());
    let stl="solid clip\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 10 0 0\nvertex 0 10 2\nendloop\nendfacet\nendsolid clip\n";
    let body=format!("--plate\r\nContent-Disposition: form-data; name=\"brim_width\"\r\n\r\n0\r\n--plate\r\nContent-Disposition: form-data; name=\"printer\"\r\n\r\ndemo\r\n--plate\r\nContent-Disposition: form-data; name=\"per_plate\"\r\n\r\n2\r\n--plate\r\nContent-Disposition: form-data; name=\"file\"; filename=\"clip.stl\"\r\nContent-Type: model/stl\r\n\r\n{stl}\r\n--plate\r\nContent-Disposition: form-data; name=\"file\"; filename=\"cap.stl\"\r\nContent-Type: model/stl\r\n\r\n{stl}\r\n--plate--\r\n");
    let (status, job) = send(
        &app,
        Request::post("/api/v1/jobs")
            .header("content-type", "multipart/form-data; boundary=plate")
            .body(Body::from(body))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{job}");
    assert_eq!(job["estimate"]["parts"], 4);
    assert_eq!(job["estimate"]["brim_width"], 0.);
    assert_eq!(job["estimate"]["brim_width_source"], "typed");
    assert_eq!(job["state"], "ready");
    assert!(job["estimate"]["note"]
        .as_str()
        .unwrap()
        .contains("whole plate"));
    for (copies, status_wanted) in [(5, StatusCode::BAD_REQUEST), (8, StatusCode::CREATED)] {
        let (status, reply) = send(
            &app,
            Request::post("/api/v1/queue")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"job":job["id"],"target":"demo","copies":copies}).to_string(),
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(status, status_wanted, "{reply}");
        if copies == 8 {
            assert_eq!(reply.as_array().unwrap().len(), 2);
        }
    }
    let (status, printers) = send(
        &app,
        Request::get("/api/v1/printers")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(printers[0]["state"], "idle");
}
#[tokio::test]
async fn damaged_plate_preparation_leaves_service_and_cancel_available() {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    let temp = tempfile::tempdir().unwrap();
    let app = app(temp.path());
    let (status, _) = send(
        &app,
        Request::post("/api/v1/jobs?printer=demo&per_plate=2&brim_width=0")
            .header("content-type", "model/3mf")
            .body(Body::from("damaged zip"))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = send(&app, Request::get("/healthz").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    // Prepare on this same service, then damage its retained plate before requesting Cancel.
    let input = temp.path().join("healthy.3mf");
    archive(&input, &model("millimeter"), None);
    let (status, job) = send(
        &app,
        Request::post("/api/v1/jobs?printer=demo&per_plate=2&brim_width=0")
            .header("content-type", "model/3mf")
            .body(Body::from(std::fs::read(input).unwrap()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{job}");
    let id = job["id"].as_str().unwrap();
    std::fs::write(temp.path().join(id).join("input.3mf"), b"damaged plate").unwrap();
    let (status, c) = send(
        &app,
        Request::post("/api/v1/confirmations")
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({"action":"cancel","printer":"demo","job":id}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{c}");
    let (status, cancelled) = send(
        &app,
        Request::post(format!("/api/v1/jobs/{id}/cancel"))
            .header("content-type", "application/json")
            .header(
                "Plugin-Confirmation",
                crate::new_job_id().unwrap().repeat(2),
            )
            .body(Body::from(
                serde_json::json!({"confirmation":c["id"]}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["state"], "cancelled");
}
#[tokio::test]
async fn cli_prepare_only_and_preview_use_synthetic_models() {
    use crate::backend::{Backend, PrinterState};
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("clip.stl");
    stl(&source);
    let config: crate::config::Config = toml::from_str(FARM).unwrap();
    let backend =
        crate::simulated::Simulated::new(config.clone(), std::sync::Arc::new(Clock)).unwrap();
    let flags = cli::Prepare {
        files: vec![source],
        printer: "demo".into(),
        per_plate: 10,
        fill_plate: false,
        spacing: 2.,
        brim_width: Some(0.),
        margin: 5.,
    };
    let job = cli::prepare(&flags, &backend, &temp.path().join("jobs"))
        .await
        .unwrap();
    assert_eq!(job.estimate.parts, Some(10));
    assert_eq!(job.state, crate::backend::JobState::Ready);
    assert_eq!(
        backend.printer("demo").await.unwrap().state,
        PrinterState::Idle
    );
    let svg = temp.path().join("plate.svg");
    cli::run_preview(
        &cli::Flags {
            command: cli::Command::Preview(cli::Preview {
                plate: flags,
                output: svg.clone(),
            }),
        },
        &config,
    )
    .await
    .unwrap();
    assert!(std::fs::read_to_string(svg).unwrap().contains("10 parts"));
}

#[tokio::test]
async fn preset_brim_changes_fit_and_matches_preview_marker_and_json() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::create_dir(root.join("print")).unwrap();
    std::fs::write(root.join("print/Draft.ini"), "brim_width=8\n").unwrap();
    let config = crate::slicer::Config {
        kind: "prusaslicer".into(),
        path: None,
        datadir: Some(root.into()),
        definition: None,
        settings: vec![],
        timeout_seconds: 1,
    };
    let printer = crate::config::Printer {
        print_profile: Some("Draft".into()),
        ..crate::config::Printer::default()
    };
    let setup = Some((config, printer));
    let settings = Settings {
        per_plate: 2,
        margin: 0.,
        ..Settings::default()
    };
    let models = [rectangle(40., 40.)];
    let zero = pack(&models, &bed(100., 100.), &settings).unwrap();
    assert_eq!(zero.placements[1].rectangle[2], 82.);
    let resolved = brim::resolve(
        settings.clone(),
        None,
        1,
        setup.clone(),
        crate::backend::Options::default(),
    )
    .await
    .unwrap();
    assert_eq!(resolved.brim_width, 8.);
    let error = pack(&models, &bed(100., 100.), &resolved).unwrap_err();
    assert!(error.contains("preset brim reservation of 8 mm"), "{error}");
    let layout = pack(&models, &bed(114., 56.), &resolved).unwrap();
    assert_eq!(layout.placements[1].rectangle, [58., 0., 114., 56.]);
    let svg = root.join("brim.svg");
    preview(&svg, &models, &layout).unwrap();
    let picture = std::fs::read_to_string(svg).unwrap();
    assert!(picture.contains("Brim reservation: 8 mm (preset)"));
    assert!(picture.contains("width=\"56\" height=\"56\""));
    let plate = root.join("plate.3mf");
    write(&plate, &models, &layout).unwrap();
    let mut estimate = crate::backend::Estimate::default();
    annotate(&plate, &mut estimate).await;
    let json = serde_json::to_value(&estimate).unwrap();
    assert_eq!(json["brim_width"], 8.);
    assert_eq!(json["brim_width_source"], "preset");
    assert!(estimate.note.unwrap().contains("8 mm (preset)"));
    let refused = brim::resolve(
        settings.clone(),
        Some(2.),
        1,
        setup.clone(),
        crate::backend::Options::default(),
    )
    .await
    .unwrap_err();
    assert!(refused.contains("2 mm") && refused.contains("8 mm"));
    let larger = brim::resolve(
        settings,
        Some(12.),
        1,
        setup,
        crate::backend::Options::default(),
    )
    .await
    .unwrap();
    assert_eq!(larger.brim_width, 12.);
    assert_eq!(larger.brim_width_source, Some(BrimSource::Typed));
}

#[tokio::test]
async fn unknown_brim_requires_a_decision_only_for_multi_part_plates() {
    let settings = Settings {
        per_plate: 2,
        ..Settings::default()
    };
    assert!(brim::resolve(
        settings.clone(),
        None,
        1,
        None,
        crate::backend::Options::default()
    )
    .await
    .unwrap_err()
    .contains("not known"));
    let zero = brim::resolve(
        settings,
        Some(0.),
        1,
        None,
        crate::backend::Options::default(),
    )
    .await
    .unwrap();
    assert_eq!(zero.brim_width, 0.);
    assert_eq!(zero.brim_width_source, Some(BrimSource::Typed));
    assert!(brim::resolve(
        Settings::default(),
        None,
        2,
        None,
        crate::backend::Options::default()
    )
    .await
    .is_err());
    assert!(brim::resolve(
        Settings {
            fill_plate: true,
            ..Settings::default()
        },
        None,
        1,
        None,
        crate::backend::Options::default()
    )
    .await
    .is_err());
    let single = brim::resolve(
        Settings::default(),
        None,
        1,
        None,
        crate::backend::Options::default(),
    )
    .await
    .unwrap();
    assert_eq!(single.brim_width, 0.);
    assert_eq!(single.brim_width_source, None);
}

#[tokio::test]
async fn api_brim_refusals_use_job_presets_before_slicing() {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::create_dir(root.join("print")).unwrap();
    for (name, width) in [("Default", 1), ("Job", 8)] {
        std::fs::write(
            root.join(format!("print/{name}.ini")),
            format!("brim_width={width}\n"),
        )
        .unwrap();
    }
    let mut config: crate::config::Config = toml::from_str(FARM).unwrap();
    config.backend.slice = true;
    // An executable is required by configuration, but none of these requests may run it.
    config.slicer = Some(crate::slicer::Config {
        kind: "prusaslicer".into(),
        path: Some(std::env::current_exe().unwrap()),
        datadir: Some(root.into()),
        definition: None,
        settings: vec![],
        timeout_seconds: 1,
    });
    config.printers[0].print_profile = Some("Default".into());
    let backend = crate::simulated::Simulated::new(config, std::sync::Arc::new(Clock)).unwrap();
    let mut server = crate::ServerConfig::default();
    server.storage.data_dir = root.join("jobs");
    server.storage.min_free = 0;
    dutchman_serve::prepare_data_dir(&server.storage.data_dir).unwrap();
    let app = crate::router(std::sync::Arc::new(backend), server);
    for (preset, width, expected) in [
        ("Job", "2", "preset brim of 8 mm"),
        ("Missing", "", "not known"),
    ] {
        let width = if width.is_empty() {
            String::new()
        } else {
            format!("&brim_width={width}")
        };
        let (status, reply) = send(
            &app,
            Request::post(format!(
                "/api/v1/jobs?printer=demo&per_plate=2&print_profile={preset}{width}"
            ))
            .header("content-type", "model/3mf")
            .body(Body::from("not reached: refuse before reading the model"))
            .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{reply}");
        assert!(reply.to_string().contains(expected), "{reply}");
    }
    let (status, _) = send(&app, Request::get("/healthz").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
}
