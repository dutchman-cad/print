use super::*;

pub(super) fn redact(path: &Path) -> Result<(Vec<u8>, Vec<String>)> {
    let bytes = read_capped(path, crate::config::MAX_CONFIG_BYTES)?;
    if bytes.len() as u64 > crate::config::MAX_CONFIG_BYTES {
        return Err("The config is too large. Check the config file before backing up.".into());
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| "Cannot read the config. Run config-check, then try again.")?;
    // Reject unknown fields before applying the reviewed redaction policy.
    let _: crate::config::Config = toml::from_str(text)
        .map_err(|_| "Cannot read the config. Run config-check, then try again.")?;
    let mut table: toml::Table = text.parse().map_err(|_| INVALID)?;
    let mut reenter = Vec::new();
    // Programs and their arguments may contain arbitrary secrets. Never save those arguments.
    if table.remove("notify").is_some() {
        reenter.push("notify (program and arguments)".into());
    }
    if let Some(upload) = table
        .get_mut("slicer_upload")
        .and_then(toml::Value::as_table_mut)
    {
        if upload.remove("keys").is_some() {
            reenter.push("slicer_upload.keys".into());
        }
        upload.insert("enabled".into(), toml::Value::Boolean(false));
    }
    if let Some(printers) = table
        .get_mut("printers")
        .and_then(toml::Value::as_array_mut)
    {
        for (number, printer) in printers.iter_mut().enumerate() {
            if let Some(printer) = printer.as_table_mut() {
                for key in ["api_key", "password", "access_code", "url", "proxy"] {
                    if printer.remove(key).is_some() {
                        reenter.push(format!("printers[{}].{key}", number + 1));
                    }
                }
            }
        }
    }
    scrub_secrets(&mut table, "", &mut reenter);
    // URL credentials can also hide inside paths or future noncredential string values.
    scrub_urls(&mut table, "", &mut reenter);
    let bytes = toml::to_string(&table).map_err(|_| INVALID)?.into_bytes();
    Ok((bytes, reenter))
}
fn scrub_secrets(table: &mut toml::Table, prefix: &str, reenter: &mut Vec<String>) {
    for key in [
        "password",
        "password_hash",
        "password_file",
        "camera_url",
        "camera_user",
        "camera_password",
        "token",
        "token_file",
        "address",
        "address_file",
    ] {
        if table.remove(key).is_some() {
            reenter.push(format!("{prefix}{key}"));
        }
    }
    for (key, value) in table {
        match value {
            toml::Value::Table(child) => scrub_secrets(child, &format!("{prefix}{key}."), reenter),
            toml::Value::Array(items) => {
                for (n, item) in items.iter_mut().enumerate() {
                    if let Some(child) = item.as_table_mut() {
                        scrub_secrets(child, &format!("{prefix}{key}[{}].", n + 1), reenter);
                    }
                }
            }
            _ => {}
        }
    }
}
fn scrub_urls(table: &mut toml::Table, prefix: &str, reenter: &mut Vec<String>) {
    for (key, value) in table {
        let field = format!("{prefix}{key}");
        scrub_value(value, &field, reenter);
    }
}
fn scrub_value(value: &mut toml::Value, field: &str, reenter: &mut Vec<String>) {
    match value {
        toml::Value::String(text) if text.contains("://") => {
            text.clear();
            reenter.push(field.into());
        }
        toml::Value::Table(table) => scrub_urls(table, &format!("{field}."), reenter),
        toml::Value::Array(values) => {
            for (i, value) in values.iter_mut().enumerate() {
                scrub_value(value, &format!("{field}[{}]", i + 1), reenter);
            }
        }
        _ => {}
    }
}

// Intentionally exhaustive patterns: adding ANY config field must make this test fail to
// compile until its backup policy is reviewed, including nested credential containers.
#[cfg(test)]
#[test]
fn backup_secret_policy_covers_every_config_field() {
    fn config(
        crate::config::Config {
            cost: _,
            history: _,
            access,
            folders: _,
            mqtt,
            messages,
            projects: _,
            backend,
            slicer,
            slicers,
            printers,
            notify,
            slicer_upload,
            server,
        }: crate::config::Config,
    ) {
        let crate::config::Backend { kind: _, slice: _ } = backend;
        let crate::config::Server {
            farm_page: _,
            metrics: _,
            view_may_stop: _,
        } = server;
        let crate::slicer_upload::Section {
            enabled: _,
            keys: _,
        } = slicer_upload;
        if let Some(crate::notify::Config {
            command: _,
            events: _,
            timeout_seconds: _,
        }) = notify
        {}
        for crate::access::Entry {
            name: _,
            role: _,
            password_file: _,
            password_hash: _,
            printers: _,
        } in access
        {}
        if let Some(crate::mqtt_status::Config {
            host: _,
            port: _,
            tls: _,
            ca_file: _,
            user: _,
            password: _,
            password_file: _,
            topic_prefix: _,
            discovery: _,
        }) = mqtt
        {}
        for crate::messages::Config {
            kind: _,
            address: _,
            address_file: _,
            preview: _,
            token: _,
            token_file: _,
            quiet: _,
            per_hour: _,
            printer: _,
            events: _,
        } in messages
        {}
        for crate::slicer::Config {
            kind: _,
            path: _,
            datadir: _,
            definition: _,
            settings: _,
            timeout_seconds: _,
        } in slicer.into_iter().chain(slicers.into_values())
        {}
        for crate::config::Printer {
            average_watts: _,
            per_hour: _,
            camera_url: _,
            camera_user: _,
            camera_password: _,
            camera_rotate: _,
            file_setup: _,
            keep_out: _,
            kind: _,
            slicer: _,
            url: _,
            proxy: _,
            host: _,
            port: _,
            ftps_port: _,
            lan_control: _,
            resume_commissioned: _,
            start_profile,
            ams_mapping: _,
            serial: _,
            access_code: _,
            ca_file: _,
            cert_sha256: _,
            api_key: _,
            username: _,
            password: _,
            nozzle_diameter: _,
            build_volume: _,
            build_volume_origin: _,
            setup: _,
            plate_type: _,
            nozzle_type: _,
            storage: _,
            slug: _,
            profile: _,
            mainboard_id: _,
            id: _,
            name: _,
            model: _,
            sliced_for: _,
            printer_profile: _,
            print_profile: _,
            filament_profile: _,
            offline: _,
            fault: _,
            external_job: _,
            fail_after_seconds: _,
            pause_uncertain: _,
            unsent_controls: _,
            uncertain_controls: _,
            bed_sensor: _,
        } in printers
        {
            let crate::bambu::StartProfile {
                name: _,
                archive_url: _,
                md5_target: _,
                leveling_field: _,
                ams_convention: _,
                bed_leveling: _,
                flow_cali: _,
                vibration_cali: _,
                layer_inspect: _,
            } = start_profile;
        }
    }
    let parsed = toml::from_str("[backend]\nkind='simulated'\n").unwrap();
    config(parsed);
}
