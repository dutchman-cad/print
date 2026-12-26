//! Exact config refusal contracts. No clients or subprocesses are created.
use super::Config;

#[test]
fn config_refusal_messages() {
    let cases = [
        ("printer_limit", r###"[backend]
kind="simulated"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
"###, "Use at most 64 printers in the config."),
        ("backend_kind", r###"[backend]
kind="other""###, "Backend kind \"other\" is not supported yet. Use simulated or printers."),
        ("mixed_slicer_tables", r###"[backend]
kind="simulated"
[slicer]
kind="prusaslicer"
[slicers.a]
kind="cura""###, "Use either [slicer] shorthand or [slicers.<name>] tables, not both."),
        ("slicer_limit", r###"[backend]
kind="simulated"
[slicers.s0]
kind="prusaslicer"
[slicers.s1]
kind="prusaslicer"
[slicers.s2]
kind="prusaslicer"
[slicers.s3]
kind="prusaslicer"
[slicers.s4]
kind="prusaslicer"
[slicers.s5]
kind="prusaslicer"
[slicers.s6]
kind="prusaslicer"
[slicers.s7]
kind="prusaslicer"
[slicers.s8]
kind="prusaslicer"
[slicers.s9]
kind="prusaslicer"
[slicers.s10]
kind="prusaslicer"
[slicers.s11]
kind="prusaslicer"
[slicers.s12]
kind="prusaslicer"
[slicers.s13]
kind="prusaslicer"
[slicers.s14]
kind="prusaslicer"
[slicers.s15]
kind="prusaslicer"
[slicers.s16]
kind="prusaslicer"
[slicers.s17]
kind="prusaslicer"
[slicers.s18]
kind="prusaslicer"
[slicers.s19]
kind="prusaslicer"
[slicers.s20]
kind="prusaslicer"
[slicers.s21]
kind="prusaslicer"
[slicers.s22]
kind="prusaslicer"
[slicers.s23]
kind="prusaslicer"
[slicers.s24]
kind="prusaslicer"
[slicers.s25]
kind="prusaslicer"
[slicers.s26]
kind="prusaslicer"
[slicers.s27]
kind="prusaslicer"
[slicers.s28]
kind="prusaslicer"
[slicers.s29]
kind="prusaslicer"
[slicers.s30]
kind="prusaslicer"
[slicers.s31]
kind="prusaslicer"
[slicers.s32]
kind="prusaslicer"
[slicers.s33]
kind="prusaslicer"
[slicers.s34]
kind="prusaslicer"
[slicers.s35]
kind="prusaslicer"
[slicers.s36]
kind="prusaslicer"
[slicers.s37]
kind="prusaslicer"
[slicers.s38]
kind="prusaslicer"
[slicers.s39]
kind="prusaslicer"
[slicers.s40]
kind="prusaslicer"
[slicers.s41]
kind="prusaslicer"
[slicers.s42]
kind="prusaslicer"
[slicers.s43]
kind="prusaslicer"
[slicers.s44]
kind="prusaslicer"
[slicers.s45]
kind="prusaslicer"
[slicers.s46]
kind="prusaslicer"
[slicers.s47]
kind="prusaslicer"
[slicers.s48]
kind="prusaslicer"
[slicers.s49]
kind="prusaslicer"
[slicers.s50]
kind="prusaslicer"
[slicers.s51]
kind="prusaslicer"
[slicers.s52]
kind="prusaslicer"
[slicers.s53]
kind="prusaslicer"
[slicers.s54]
kind="prusaslicer"
[slicers.s55]
kind="prusaslicer"
[slicers.s56]
kind="prusaslicer"
[slicers.s57]
kind="prusaslicer"
[slicers.s58]
kind="prusaslicer"
[slicers.s59]
kind="prusaslicer"
[slicers.s60]
kind="prusaslicer"
[slicers.s61]
kind="prusaslicer"
[slicers.s62]
kind="prusaslicer"
[slicers.s63]
kind="prusaslicer"
[slicers.s64]
kind="prusaslicer"
"###, "Use at most 64 slicers."),
        ("slice_without_slicer", r###"[backend]
kind="simulated"
slice=true"###, "Set [slicers.<name>] or [slicer] when backend.slice is true."),
        ("fault", r###"[backend]
kind="simulated"
[[printers]]
id="p"
name="Printer"
model="Model"
fault="other""###, "Printer p sets an unsupported fault. Use \"error\" or \"attention\"."),
        ("external_job", r###"[backend]
kind="simulated"
[[printers]]
id="p"
name="Printer"
model="Model"
external_job=" ""###, "Printer p needs a plain external_job name of at most 256 bytes."),
        ("failure_timer", r###"[backend]
kind="simulated"
[[printers]]
id="p"
name="Printer"
model="Model"
fail_after_seconds=0"###, "Printer p sets fail_after_seconds outside 1 to 31536000. Choose a value in that range."),
        ("conflicting_scenarios", r###"[backend]
kind="simulated"
[[printers]]
id="p"
name="Printer"
model="Model"
offline=true
fault="error""###, "Printer p sets more than one of offline, fault, and external_job. Choose one."),
        ("unknown_control", r###"[backend]
kind="simulated"
[[printers]]
id="p"
name="Printer"
model="Model"
unsent_controls=["clear"]"###, "Printer p sets an unsupported unsent_controls list. Use only start, pause, resume, cancel, and stop."),
        ("both_outcomes", r###"[backend]
kind="simulated"
[[printers]]
id="p"
name="Printer"
model="Model"
unsent_controls=["stop"]
uncertain_controls=["stop"]"###, "Printer p lists a control in both unsent_controls and uncertain_controls. Choose one."),
        ("id", r###"[backend]
kind="simulated"
[[printers]]
id="\n"
name="Printer"
model="Model"
"###, "Give each printer a unique id of at most 64 letters, digits, hyphens, or underscores."),
        ("name", r###"[backend]
kind="simulated"
[[printers]]
id="p"
name="\n"
model="Model"
"###, "Give each printer a plain name of at most 256 bytes."),
        ("model", r###"[backend]
kind="simulated"
[[printers]]
id="p"
name="Printer"
model="\n"
"###, "Give each printer a plain model of at most 256 bytes."),
        ("duplicate_id", r###"[backend]
kind="simulated"
[[printers]]
id="p"
name="Printer"
model="Model"
[[printers]]
id="p"
name="Printer"
model="Model"
"###, "Give each printer a unique id of at most 64 letters, digits, hyphens, or underscores."),
        ("profile_hyphen", r###"[backend]
kind="simulated"
[[printers]]
id="p"
name="Printer"
model="Model"
printer_profile="-x""###, "Profile names can't start with '-'. Choose a name without a leading hyphen."),
        ("profile_empty", r###"[backend]
kind="simulated"
[[printers]]
id="p"
name="Printer"
model="Model"
printer_profile="""###, "Use plain profile names of 1–256 bytes."),
        ("prusalink_url_parse", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="prusalink"
url="http://["
api_key="key"
"###, "Set a printer URL as http://host[:port] or https://host[:port]."),
        ("prusalink_url_shape", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="prusalink"
url="ftp://127.0.0.1"
api_key="key"
"###, "Set a printer URL as http://host[:port] or https://host[:port], without credentials or a path."),
        ("prusalink_port", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="prusalink"
url="http://127.0.0.1:0"
api_key="key"
"###, "Set a printer port between 1 and 65535."),
        ("prusalink_authentication", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="prusalink"
url="http://127.0.0.1"
api_key="key"
username="user"
"###, "Set either api_key or username and password for each printer."),
        ("prusalink_credential_length", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="prusalink"
url="http://127.0.0.1"
api_key="xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
"###, "Use credentials of at most 1024 bytes without control characters."),
        ("prusalink_nozzle", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="prusalink"
url="http://127.0.0.1"
api_key="key"
nozzle_diameter=0
"###, "Set nozzle_diameter in millimetres, greater than 0 and at most 10."),
        ("prusalink_storage", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="prusalink"
url="http://127.0.0.1"
api_key="key"
storage="/"
"###, "Set storage to a single storage path name, such as local or usb."),
        ("octoprint_url_parse", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="octoprint"
url="http://["
api_key="key"
"###, "Set an OctoPrint http or https URL."),
        ("octoprint_url_shape", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="octoprint"
url="ftp://127.0.0.1"
api_key="key"
"###, "Set an OctoPrint http or https URL without credentials, query, or escaped path segments."),
        ("octoprint_port", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="octoprint"
url="http://127.0.0.1:0"
api_key="key"
"###, "Set a printer port between 1 and 65535."),
        ("octoprint_authentication", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="octoprint"
url="http://127.0.0.1"
api_key="key"
username="user"
"###, "Set only api_key for OctoPrint authentication. HTTPS requires a normally trusted certificate."),
        ("moonraker_url_parse", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="moonraker"
url="http://["
"###, "Set a Moonraker http or https URL."),
        ("moonraker_url_shape", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="moonraker"
url="ftp://127.0.0.1"
"###, "Set a Moonraker http or https URL without credentials, query, or escaped path segments."),
        ("moonraker_port", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="moonraker"
url="http://127.0.0.1:0"
"###, "Set a printer port between 1 and 65535."),
        ("moonraker_authentication", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="moonraker"
url="http://127.0.0.1"
username="user"
"###, "Set only api_key for Moonraker authentication. HTTPS requires a normally trusted certificate."),
        ("duet_url_parse", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="duet"
url="http://["
"###, "Set a Duet http or https URL."),
        ("duet_url_shape", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="duet"
url="ftp://127.0.0.1"
"###, "Set a Duet http or https URL without credentials, query, or escaped path segments."),
        ("duet_port", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="duet"
url="http://127.0.0.1:0"
"###, "Set a printer port between 1 and 65535."),
        ("duet_authentication", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="duet"
url="http://127.0.0.1"
username="user"
"###, "Set only an optional plain password of at most 256 bytes for Duet. HTTPS requires a normally trusted certificate."),
        ("duet_nozzle", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="duet"
url="http://127.0.0.1"
nozzle_diameter=0
"###, "Set nozzle_diameter in millimetres, greater than 0 and at most 10."),
        ("repetier_url_parse", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="repetier"
url="http://["
api_key="key"
slug="p"
"###, "Set a Repetier-Server http or https URL."),
        ("repetier_url_shape", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="repetier"
url="ftp://127.0.0.1"
api_key="key"
slug="p"
"###, "Set a Repetier-Server http or https URL without credentials, query, or escaped path segments."),
        ("repetier_port", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="repetier"
url="http://127.0.0.1:0"
api_key="key"
slug="p"
"###, "Set a printer port between 1 and 65535."),
        ("repetier_authentication", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="repetier"
url="http://127.0.0.1"
api_key="key"
slug="p"
username="user"
"###, "Set only api_key for Repetier-Server authentication. HTTPS requires a normally trusted certificate."),
        ("repetier_nozzle", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="repetier"
url="http://127.0.0.1"
api_key="key"
slug="p"
nozzle_diameter=0
"###, "Set nozzle_diameter in millimetres, greater than 0 and at most 10."),
        ("repetier_slug", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="repetier"
url="http://127.0.0.1"
api_key="key"
slug=""
"###, "Set slug to the Repetier-Server printer slug: 1–64 letters, digits, hyphens, or underscores."),
        ("snapmaker-2_host", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="snapmaker-2"
host=""
"###, "Set host to the Snapmaker printer's hostname or IP address, without a scheme or path."),
        ("snapmaker-2_port", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="snapmaker-2"
host="127.0.0.1"
port=0
"###, "Set a printer port between 1 and 65535."),
        ("snapmaker-2_extra_fields", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="snapmaker-2"
host="127.0.0.1"
url="http://127.0.0.1"
"###, "Set only host and an optional port for Snapmaker 2.0, J1, and Artisan printers. Print does not slice or send jobs to them, so leave slicer and slicer profiles unset."),
        ("elegoo-sdcp_profile", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="elegoo-sdcp"
host="127.0.0.1"
profile="other"
"###, "Set profile to centauri or resin for each Elegoo SDCP printer."),
        ("elegoo-sdcp_host", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="elegoo-sdcp"
host=""
profile="resin"
"###, "Set host to the Elegoo printer's hostname or IP address, without a scheme or path."),
        ("elegoo-sdcp_port", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="elegoo-sdcp"
host="127.0.0.1"
profile="resin"
port=0
"###, "Set a printer port between 1 and 65535."),
        ("elegoo-sdcp_mainboard", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="elegoo-sdcp"
host="127.0.0.1"
profile="resin"
mainboard_id="!"
"###, "Set mainboard_id to the printer's MainboardID: at most 64 letters and digits."),
        ("elegoo-sdcp_extra_fields", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="elegoo-sdcp"
host="127.0.0.1"
profile="resin"
url="http://127.0.0.1"
"###, "Set only host, profile, and optional port and mainboard_id for Elegoo SDCP printers. Print does not slice or send jobs to them, so leave slicer and slicer profiles unset."),
        ("bambu_host", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="bambu"
host=""
serial="SERIAL"
access_code="secret"
cert_sha256="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
"###, "Set Bambu host to an IP address or hostname without a port or URL."),
        ("bambu_host_port", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="bambu"
host="localhost:123"
serial="SERIAL"
access_code="secret"
cert_sha256="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
"###, "Set Bambu host without a port or URL."),
        ("bambu_port", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="bambu"
host="127.0.0.1"
serial="SERIAL"
access_code="secret"
cert_sha256="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
port=0
"###, "Set the Bambu port between 1 and 65535."),
        ("bambu_ftps", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="bambu"
host="127.0.0.1"
serial="SERIAL"
access_code="secret"
cert_sha256="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
ftps_port=0
"###, "Set the Bambu ftps_port between 1 and 65535."),
        ("bambu_serial", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="bambu"
host="127.0.0.1"
serial=""
access_code="secret"
cert_sha256="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
"###, "Set the Bambu printer serial to at most 64 letters, digits, or hyphens."),
        ("bambu_access_code", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="bambu"
host="127.0.0.1"
serial="SERIAL"
access_code=""
cert_sha256="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
"###, "Set the Bambu LAN access_code without control characters."),
        ("bambu_trust", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="bambu"
host="127.0.0.1"
serial="SERIAL"
access_code="secret"
"###, "Set exactly one Bambu ca_file or cert_sha256 trust decision."),
        ("bambu_fingerprint", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="bambu"
host="127.0.0.1"
serial="SERIAL"
access_code="secret"
cert_sha256="bad"
"###, "Set cert_sha256 to the certificate's 64 hexadecimal SHA-256 digits."),
        ("bambu_url", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="bambu"
host="127.0.0.1"
serial="SERIAL"
access_code="secret"
cert_sha256="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
url="http://127.0.0.1"
"###, "Use host, serial, and access_code for Bambu LAN monitoring."),
        ("bambu_ams", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="bambu"
host="127.0.0.1"
serial="SERIAL"
access_code="secret"
cert_sha256="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
ams_mapping={ "0" = 1 }
"###, "Set ams_mapping keys to filament numbers 1–64 and slots to 0–15."),
        ("bambu_start_profile", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="bambu"
host="127.0.0.1"
serial="SERIAL"
access_code="secret"
cert_sha256="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
start_profile={ name = "other" }
"###, "Choose the documented lan-project-1 start_profile values in docs/print.md."),
        ("real_scenario", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="moonraker"
url="http://127.0.0.1"
offline=true"###, "Printer p sets a simulation scenario. Scenario settings work only with the simulated backend."),
        ("printer_kind_missing", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
"###, "Printer p: kind is missing or not supported yet. Set kind to one of: prusalink, octoprint, moonraker, snapmaker-u1, snapmaker-2, snapmaker-j1, duet, duet-sbc, repetier, bambu, elegoo-sdcp."),
        ("printer_kind_unknown", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="other""###, "Printer p: kind is missing or not supported yet. Set kind to one of: prusalink, octoprint, moonraker, snapmaker-u1, snapmaker-2, snapmaker-j1, duet, duet-sbc, repetier, bambu, elegoo-sdcp."),
        ("printer_storage", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="octoprint"
url="http://127.0.0.1"
api_key="key"
storage="local""###, "Set storage only for PrusaLink printers."),
        ("printer_nozzle", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="octoprint"
url="http://127.0.0.1"
api_key="key"
nozzle_diameter=0.4"###, "Set nozzle_diameter only for Duet, Repetier-Server, and PrusaLink printers."),
        ("printer_slug", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="octoprint"
url="http://127.0.0.1"
api_key="key"
slug="p""###, "Set slug only for Repetier-Server printers."),
        ("printer_sdcp", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="octoprint"
url="http://127.0.0.1"
api_key="key"
profile="resin""###, "Set profile and mainboard_id only for Elegoo SDCP printers."),
        ("printer_profiles", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="octoprint"
url="http://127.0.0.1"
api_key="key"
"###, "Set printer, print, and filament profiles for each printer."),
        ("slicer_selection_missing", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="prusalink"
url="http://127.0.0.1"
api_key="key"
printer_profile="p"
print_profile="p"
filament_profile="p"
"###, "Printer p needs a slicer of kind prusaslicer. Add [slicers.<name>] and select it with slicer."),
        ("slicer_selection_unknown", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="prusalink"
url="http://127.0.0.1"
api_key="key"
printer_profile="p"
print_profile="p"
filament_profile="p"
slicer="absent"
"###, "Printer p names an unknown slicer. Add [slicers.<name>] or change its slicer name."),
        ("slicer_selection_ambiguous", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="prusalink"
url="http://127.0.0.1"
api_key="key"
printer_profile="p"
print_profile="p"
filament_profile="p"
[slicers.a]
kind="prusaslicer"
[slicers.b]
kind="prusaslicer""###, "Printer p has ambiguous slicer choices. Set its slicer to a configured name."),
        ("slicer_selection_wrong_kind", r###"[backend]
kind="printers"
[[printers]]
id="p"
name="Printer"
model="Model"
kind="prusalink"
url="http://127.0.0.1"
api_key="key"
printer_profile="p"
print_profile="p"
filament_profile="p"
slicer="a"
[slicers.a]
kind="orcaslicer""###, "Printer p requires prusaslicer. Choose a slicer of that kind."),
        ("kind_slicer", r###"[backend]
kind="simulated"
[slicer]
kind="other""###, "Slicer kind \"other\" is not supported yet. Use prusaslicer, orcaslicer or cura."),
        ("kind_slicers_named", r###"[backend]
kind="simulated"
[slicers.named]
kind="other""###, "Slicer kind \"other\" is not supported yet. Use prusaslicer, orcaslicer or cura."),
        ("cura_datadir_slicer", r###"[backend]
kind="simulated"
[slicer]
kind="cura"
datadir=".""###, "Cura does not use slicer.datadir. Set slicer.definition and slicer.settings."),
        ("cura_datadir_slicers_named", r###"[backend]
kind="simulated"
[slicers.named]
kind="cura"
datadir=".""###, "Cura does not use slicer.datadir. Set slicer.definition and slicer.settings."),
        ("cura_definition_slicer", r###"[backend]
kind="simulated"
[slicer]
kind="cura""###, "Set slicer.definition to a CuraEngine definition JSON file."),
        ("cura_definition_slicers_named", r###"[backend]
kind="simulated"
[slicers.named]
kind="cura""###, "Set slicer.definition to a CuraEngine definition JSON file."),
        ("cura_count_slicer", r###"[backend]
kind="simulated"
[slicer]
kind="cura"
definition="Cargo.toml"
settings=["Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml"]"###, "Use at most 32 Cura settings files."),
        ("cura_count_slicers_named", r###"[backend]
kind="simulated"
[slicers.named]
kind="cura"
definition="Cargo.toml"
settings=["Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml","Cargo.toml"]"###, "Use at most 32 Cura settings files."),
        ("cura_file_slicer", r###"[backend]
kind="simulated"
[slicer]
kind="cura"
definition="""###, "Cannot locate Cura definition or settings file. Set slicer.definition and slicer.settings to existing files."),
        ("cura_file_slicers_named", r###"[backend]
kind="simulated"
[slicers.named]
kind="cura"
definition="""###, "Cannot locate Cura definition or settings file. Set slicer.definition and slicer.settings to existing files."),
        ("non_cura_fields_slicer", r###"[backend]
kind="simulated"
[slicer]
kind="prusaslicer"
definition="x""###, "Use slicer.definition and slicer.settings only with kind cura."),
        ("non_cura_fields_slicers_named", r###"[backend]
kind="simulated"
[slicers.named]
kind="prusaslicer"
definition="x""###, "Use slicer.definition and slicer.settings only with kind cura."),
        ("timeout_slicer", r###"[backend]
kind="simulated"
[slicer]
kind="prusaslicer"
timeout_seconds=0"###, "Set slicer.timeout_seconds between 1 and 86400."),
        ("timeout_slicers_named", r###"[backend]
kind="simulated"
[slicers.named]
kind="prusaslicer"
timeout_seconds=0"###, "Set slicer.timeout_seconds between 1 and 86400."),
    ];
    for (name, text, expected) in cases {
        // Parse separately so a syntax error cannot masquerade as validation coverage.
        let config: Config = toml::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        let error = config
            .validate()
            .err()
            .unwrap_or_else(|| panic!("{name}: accepted"));
        assert_eq!(error, expected, "{name}");
        let diagnostic = match name {
            "duplicate_id" => "Printer p: duplicate id. Give each printer a unique id.",
            "printer_kind_unknown" => "Printer p: kind is missing or not supported yet. Set kind to one of: prusalink, octoprint, moonraker, snapmaker-u1, snapmaker-2, snapmaker-j1, duet, duet-sbc, repetier, bambu, elegoo-sdcp.",
            "snapmaker-2_port" | "elegoo-sdcp_port" | "bambu_port" => "Printer p: port cannot be 0. Use an integer between 1 and 65535.",
            "bambu_ftps" => "Printer p: ftps_port cannot be 0. Use an integer between 1 and 65535.",
            "snapmaker-2_host" | "elegoo-sdcp_host" | "bambu_host" | "bambu_host_port" => "Printer p: host is not a hostname or IP address. Set it without a scheme, path, or port.",
            _ => expected,
        };
        assert_eq!(
            Config::from_text(text, None).err().as_deref(),
            Some(diagnostic),
            "{name}: public parser"
        );
        assert!(error.ends_with('.'), "{name}: sentence punctuation");
        let lower = error.to_lowercase();
        assert!(
            !lower.contains("invalid") && !lower.contains("corrupt"),
            "{name}: blame-free wording"
        );
        assert!(
            [
                "Set ",
                "Use ",
                "Choose ",
                "Give ",
                "Add ",
                "needs a plain",
                "Scenario settings work only"
            ]
            .iter()
            .any(|action| error.contains(action)),
            "{name}: actionable correction"
        );
        if lower.contains("not supported") {
            assert!(
                lower.contains("not supported yet"),
                "{name}: feature gap wording"
            );
        }
    }
}

#[test]
fn missing_and_nonregular_config_files_have_specific_errors() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.toml");
    assert!(Config::load(&missing)
        .err()
        .unwrap()
        .starts_with(&format!("Cannot open config {}:", missing.display())));
    #[cfg(unix)]
    assert_eq!(
        Config::load(dir.path()).err().unwrap(),
        "Choose a config file that is a regular file."
    );
}

#[test]
fn proxy_is_refused_for_simulation_and_unsupported_printer_kinds() {
    for (backend, kind) in [("simulated", "octoprint"), ("printers", "bambu")] {
        let text = format!(
            r#"
[backend]
kind = "{backend}"
[[printers]]
id = "p"
name = "Printer"
model = "Synthetic"
kind = "{kind}"
proxy = "http://127.0.0.1:12345"
"#
        );
        assert_eq!(Config::from_text(&text, None).err().unwrap(), "Proxy configuration is not supported yet for this printer kind. Use PrusaLink, OctoPrint, Moonraker, Duet, or Repetier-Server.");
    }
}

#[test]
fn isolated_default_config_folder() {
    const FLAG: &str = "DUTCHMAN_TEST_CONFIG_FOLDER";
    if let Some(mode) = std::env::var_os(FLAG) {
        if mode == "missing" {
            assert_eq!(
                super::default_path().unwrap_err(),
                "Cannot find your config folder. Set --config FILE."
            );
        } else {
            assert_eq!(
                super::default_path().unwrap(),
                std::path::PathBuf::from("synthetic-home")
                    .join(".config/dutchman-print/config.toml")
            );
        }
        return;
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    for mode in ["missing", "fallback"] {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", "config::tests::isolated_default_config_folder"]);
        child
            .env(FLAG, mode)
            .env_remove("HOME")
            .env("XDG_CONFIG_HOME", "relative");
        if mode == "fallback" {
            child.env("HOME", "synthetic-home");
        }
        assert!(child.status().unwrap().success());
    }
}

/// Naming mistakes must never refuse a config that worked before.
#[test]
fn diagnostics_keep_accepting_working_configs() {
    let printer = "[[printers]]\nid='p'\nname='Printer'\nmodel='Model'\n";
    for text in [
        // Simulated printers ignore connection settings.
        format!("[backend]\nkind='simulated'\n{printer}kind='other'\nhost='http://x/'\nport=0\n"),
        // The certificate is public and may not exist yet, for example while init runs.
        format!("[backend]\nkind='printers'\n[slicer]\nkind='orcaslicer'\n{printer}printer_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nkind='bambu'\nhost='my_printer'\nserial='SERIAL'\naccess_code='secret'\nca_file='not-created-yet.pem'\n"),
    ] {
        assert_eq!(Config::from_text(&text, None).err(), None, "{text}");
    }
}

#[test]
fn backend_kind_uses_plain_text() {
    let config: Config = toml::from_str(
        r###"[backend]
kind="unknown\\kind""###,
    )
    .unwrap();
    assert_eq!(
        config.validate().unwrap_err(),
        r###"Backend kind "unknown\kind" is not supported yet. Use simulated or printers."###
    );
}

#[test]
fn simulator_fault_uses_plain_text() {
    let config: Config = toml::from_str(
        r###"[backend]
kind="simulated"
[[printers]]
id="p"
name="Printer"
model="Model"
fault="unknown\\fault""###,
    )
    .unwrap();
    assert_eq!(
        config.validate().unwrap_err(),
        r###"Printer p sets an unsupported fault. Use "error" or "attention"."###
    );
}

#[test]
fn slicer_kind_uses_plain_text() {
    let config: Config = toml::from_str(
        r###"[backend]
kind="simulated"
[slicer]
kind="unknown\\kind""###,
    )
    .unwrap();
    assert_eq!(
        config.validate().unwrap_err(),
        r###"Slicer kind "unknown\kind" is not supported yet. Use prusaslicer, orcaslicer or cura."###
    );
}

// This is the loader path before the diagnostic pass was enabled.
fn typed_load(text: &str) -> Result<Config, String> {
    let config: Config = toml::from_str(text).map_err(|_| "TOML".to_string())?;
    config.validate_mode(None)?;
    Ok(config)
}

#[test]
fn diagnostics_preserve_loader_acceptance_for_every_kind() {
    for kind in super::PRINTER_KINDS {
        let settings = match *kind {
            "bambu" => format!(
                "host='127.0.0.1'\nserial='Synthetic'\naccess_code='synthetic'\ncert_sha256='{}'\n",
                "a".repeat(64)
            ),
            "elegoo-sdcp" => "host='127.0.0.1'\nprofile='resin'\n".into(),
            "snapmaker-2" | "snapmaker-j1" => "host='127.0.0.1'\n".into(),
            "repetier" => "url='http://127.0.0.1'\napi_key='synthetic'\nslug='demo'\n".into(),
            "prusalink" | "octoprint" => "url='http://127.0.0.1'\napi_key='synthetic'\n".into(),
            _ => "url='http://127.0.0.1'\n".into(),
        };
        let monitoring = matches!(*kind, "elegoo-sdcp" | "snapmaker-2" | "snapmaker-j1");
        let profiles = if monitoring {
            String::new()
        } else {
            format!(
                "[slicer]\nkind='{}'\n",
                if *kind == "bambu" {
                    "orcaslicer"
                } else {
                    "prusaslicer"
                }
            )
        };
        let printer = if monitoring {
            String::new()
        } else {
            "printer_profile='Printer'\nprint_profile='Print'\nfilament_profile='Filament'\n".into()
        };
        let base = format!(
            "[backend]\nkind='printers'\n{profiles}[[printers]]\nid='demo'\nname='Demo'\nmodel=''\nkind='{kind}'\n{settings}{printer}"
        );
        assert!(typed_load(&base).is_ok(), "{kind}");
        for field in ["port", "ftps_port"] {
            for number in [0, 1, 65535] {
                let text = format!("{base}{field}={number}\n");
                let before = typed_load(&text).is_ok();
                assert_eq!(
                    Config::from_text(&text, None).is_ok(),
                    before,
                    "{kind} {field}={number}"
                );
            }
        }
        for host in [
            "127.0.0.1",
            "::1",
            "printer.local",
            "-bad",
            "http://private/",
        ] {
            let mut value: toml::Table = base.parse().unwrap();
            let entries = value.get_mut("printers").unwrap().as_array_mut().unwrap();
            entries
                .first_mut()
                .unwrap()
                .as_table_mut()
                .unwrap()
                .insert("host".into(), toml::Value::String(host.into()));
            let text = toml::to_string(&value).unwrap();
            assert_eq!(
                Config::from_text(&text, None).is_ok(),
                typed_load(&text).is_ok(),
                "{kind} {host}"
            );
        }
    }
}

#[test]
fn diagnostic_document_shapes_match_typed_loading() {
    for text in [
        "",
        "backend.kind='simulated'",
        "backend={kind='simulated'}",
        "backend={kind='simulated'}\nprinters=[]",
        "backend={kind='simulated'}\nprinters=[{id='p',name='P',model=''}]",
        "backend={kind='simulated'}\n[[printers]]\nid='p'\nname='P'\nmodel=''\nstart_profile.bed_leveling=true\nams_mapping.1=0",
        "backend={kind='simulated'}\n[printers]\nid='p'\nname='P'\nmodel=''",
        "backend={kind='simulated'}\n[extra]",
        "backend={kind='simulated',extra=true}",
        "backend={kind='simulated'}\nprinters=[1]",
        "backend={kind='simulated'}\nprinters=[{id='p',name='P',model=''}, {id='p',name='P',model=''}]",
        "backend={kind='simulated'}\nprinters=[{id='p',name='P'}]",
        "backend={kind='simulated'}\nprinters=[{id='p',name='P',model='',unknown=true}]",
    ] {
        assert_eq!(Config::from_text(text, None).is_ok(), typed_load(text).is_ok(), "{text}");
    }
}

#[test]
fn diagnostic_missing_kind_and_nested_profile_have_actionable_messages() {
    let base = "[backend]\nkind='printers'\n[[printers]]\nid='p'\nname='P'\nmodel=''\n";
    assert_eq!(
        super::diagnose_printers(base).unwrap_err(),
        format!(
            "Printer p: kind is missing or not supported yet. Set kind to one of: {}.",
            super::PRINTER_KINDS.join(", ")
        )
    );
    for setting in [
        "start_profile=42",
        "start_profile={bed_leveling='synthetic-secret'}",
        "start_profile={unknown='synthetic-secret'}",
    ] {
        assert_eq!(super::diagnose_printers(&format!("{base}{setting}")).unwrap_err(),
            "Printer p: start_profile has the wrong type. Use a table with the documented start_profile fields and types in docs/print.md.");
    }
}

#[test]
fn diagnostic_size_and_count_boundaries() {
    let base = "backend={kind='simulated'}\n";
    let mut text = base.to_string();
    text.extend(std::iter::repeat_n(
        ' ',
        super::MAX_CONFIG_BYTES as usize - base.len(),
    ));
    assert!(Config::from_text(&text, None).is_ok());
    text.push(' ');
    assert_eq!(
        super::diagnose_printers(&text).unwrap_err(),
        "Config exceeds 1 MiB. Use at most 64 printers."
    );
    let mut text = base.to_string();
    for index in 0..super::MAX_PRINTERS {
        text.push_str(&format!(
            "[[printers]]\nid='p{index}'\nname='P'\nmodel=''\n"
        ));
    }
    assert!(Config::from_text(&text, None).is_ok());
    text.push_str("[[printers]]\nid='overflow'\nname='P'\nmodel=''\n");
    assert_eq!(
        super::diagnose_printers(&text).unwrap_err(),
        "Use at most 64 printers in the config."
    );
}

#[test]
fn diagnostic_label_does_not_repeat_private_values() {
    for field in ["api_key", "password", "access_code", "proxy", "url", "host"] {
        let text = format!("backend={{kind='simulated'}}\n[[printers]]\nid='synthetic-private'\nmodel=''\n{field}='synthetic-private'");
        assert_eq!(
            super::diagnose_printers(&text).unwrap_err(),
            "Printer entry 1: missing name. Add name as a string."
        );
    }
}

#[test]
fn short_example_secrets_do_not_change_setting_names() {
    assert_eq!(
        super::private_diagnostic("api_key='key'", "Set api_key.".into()),
        "Set api_key."
    );
    assert_eq!(
        super::private_diagnostic("api_key='secret-key'", "Invalid secret-key.".into()),
        "Invalid [redacted]."
    );
}

#[test]
fn short_private_values_are_redacted_only_as_whole_tokens() {
    for (secret, setting, word) in [
        ("key", "api_key", "monkey"),
        ("port", "ftps_port", "portable"),
        ("print", "print_profile", "printing"),
    ] {
        for field in ["api_key", "password", "access_code"] {
            let text = format!("{field}='{secret}'");
            let message = format!(
                "{secret} '{secret}', {setting} {word} {secret}_suffix prefix_{secret} é{secret} {secret}９ {secret}"
            );
            let expected = format!(
                "[redacted] '[redacted]', {setting} {word} {secret}_suffix prefix_{secret} é{secret} {secret}９ [redacted]"
            );
            assert_eq!(super::private_diagnostic(&text, message), expected);
        }
    }
}

#[test]
fn long_private_values_still_redact_inside_words_and_empty_values_are_ignored() {
    assert_eq!(
        super::private_diagnostic(
            "password='secret'\naccess_code=''",
            "prefixsecretsuffix".into()
        ),
        "prefix[redacted]suffix"
    );
}

#[test]
fn short_private_values_reused_as_unknown_settings_are_redacted() {
    for secret in ["key", "pass", "print"] {
        for field in ["password", "access_code"] {
            let text = format!(
                "backend={{kind='simulated'}}\n[[printers]]\nid='bench'\nname='Bench'\nmodel='Model'\n{field}='{secret}'\n{secret}='unused'"
            );
            assert_eq!(
                Config::from_text(&text, None).err().unwrap(),
                format!(
                    "Printer bench: unknown field [redacted]. Remove this setting; see docs/{}.md.",
                    if secret == "print" {
                        "[redacted]"
                    } else {
                        "print"
                    }
                )
            );
        }
    }
}

/// `Cargo.toml` stands in for Cura's files: loading checks only that they exist.
const CURA: &str = "kind='cura'\ndefinition='Cargo.toml'\nsettings=['Cargo.toml']\n";
const PRESETS: &str = "printer_profile='p'\nprint_profile='p'\nfilament_profile='p'\n";

#[test]
fn cura_printers_load_without_preset_names_and_refuse_them() {
    for (kind, address) in [
        ("octoprint", "url='http://127.0.0.1'\napi_key='key'\n"),
        ("moonraker", "url='http://127.0.0.1'\n"),
        ("snapmaker-u1", "url='http://127.0.0.1'\n"),
        ("duet", "url='http://127.0.0.1'\n"),
        ("duet-sbc", "url='http://127.0.0.1'\n"),
        (
            "repetier",
            "url='http://127.0.0.1'\napi_key='key'\nslug='demo'\n",
        ),
    ] {
        let base = format!("[backend]\nkind='printers'\n[slicer]\n{CURA}[[printers]]\nid='p'\nname='P'\nmodel='M'\nkind='{kind}'\n{address}");
        assert_eq!(Config::from_text(&base, None).err(), None, "{kind}");
        for name in PRESETS.lines() {
            assert_eq!(
                Config::from_text(&format!("{base}{name}\n"), None)
                    .err()
                    .as_deref(),
                Some(crate::slicer::CURA_NAMES),
                "{kind} {name}"
            );
        }
    }
}

#[test]
fn preset_names_depend_on_the_slicer_each_printer_uses() {
    let text = |choice: &str, names: &str| {
        format!("[backend]\nkind='printers'\n[slicers.presets]\nkind='prusaslicer'\n[slicers.files]\n{CURA}[[printers]]\nid='p'\nname='P'\nmodel='M'\nkind='moonraker'\nurl='http://127.0.0.1'\n{choice}{names}")
    };
    let error = |choice, names| Config::from_text(&text(choice, names), None).err();
    let missing = "Set printer, print, and filament profiles for each printer.";
    assert_eq!(error("slicer='files'\n", ""), None);
    assert_eq!(error("slicer='presets'\n", PRESETS), None);
    assert_eq!(error("slicer='presets'\n", "").as_deref(), Some(missing));
    assert_eq!(
        error("slicer='files'\n", PRESETS).as_deref(),
        Some(crate::slicer::CURA_NAMES)
    );
    // Until a slicer is chosen, whether names are needed is unknown.
    assert!(error("", "").unwrap().contains("ambiguous slicer choices"));
    // PrusaLink never uses Cura, so its missing names are still what to fix first.
    let prusalink = text("", "").replace("kind='moonraker'", "kind='prusalink'\napi_key='key'");
    assert_eq!(
        Config::from_text(&prusalink, None).err().as_deref(),
        Some(missing)
    );
}

#[test]
fn simulated_printers_refuse_preset_names_only_when_cura_slices() {
    let text = |slice: bool| {
        format!("[backend]\nkind='simulated'\nslice={slice}\n[slicer]\n{CURA}[[printers]]\nid='p'\nname='P'\nmodel='M'\nprint_profile='p'\n")
    };
    assert_eq!(Config::from_text(&text(false), None).err(), None);
    assert_eq!(
        Config::from_text(&text(true), None).err().as_deref(),
        Some(crate::slicer::CURA_NAMES)
    );
}

#[test]
fn a_real_printer_without_a_slicer_says_so() {
    let text = |tables: &str, choice: &str| {
        format!("[backend]\nkind='printers'\n{tables}[[printers]]\nid='p'\nname='P'\nmodel='M'\nkind='prusalink'\nurl='http://127.0.0.1'\napi_key='key'\n{choice}")
    };
    let error = |tables, choice| Config::from_text(&text(tables, choice), None).err();
    assert_eq!(error("", "slicer='none'\n"), None);
    // Leaving the slicer out by mistake is still refused.
    assert!(error("", "").is_some());
    // A slicer table with that name is used as before.
    let table = "[slicers.none]\nkind='orcaslicer'\n";
    let names = format!("slicer='none'\n{PRESETS}");
    assert!(error(table, &names)
        .unwrap()
        .contains("requires prusaslicer"));
}

#[test]
fn a_build_volume_is_checked_when_the_config_is_read() {
    let read = |backend: &str, setting: &str| {
        let text = format!(
            "backend={{kind='{backend}'}}\n[[printers]]\nid='p'\nname='P'\nmodel='M'\n{setting}\n"
        );
        Config::from_text(&text, None).map(|config| config.printers[0].build_volume.clone())
    };
    assert_eq!(read("simulated", ""), Ok(None));
    // Whole numbers and fractions.
    let size = Ok(Some(vec![250.0, 210.5, 220.0]));
    assert_eq!(read("simulated", "build_volume=[250, 210.5, 220]"), size);
    let delta = "build_volume=[250, 210.5, 220]\nbuild_volume_origin=[-125, -105.25]";
    assert_eq!(read("simulated", delta), size);
    for (setting, message) in [
        ("build_volume=[250, 210]", "Printer p needs three numbers in build_volume: the width, depth, and height in mm, each over 0 and at most 10000, such as [250, 210, 220]."),
        ("build_volume=250", "Printer p: build_volume has the wrong type. Use the width, depth, and height in mm, such as [250, 210, 220]."),
        ("build_volume_origin=[0, 0]", "Printer p sets build_volume_origin without build_volume. Set build_volume too, or remove it."),
        ("build_volume_origin='x'", "Printer p: build_volume_origin has the wrong type. Use the lowest X and Y of the bed in mm, such as [-125, -125]."),
        ("build_volume=[1, 1, 1]\nbuild_volume_origin=[nan, 0]", "Printer p needs two numbers in build_volume_origin: the lowest X and Y of the bed in mm, such as [-125, -125]."),
    ] {
        assert_eq!(read("simulated", setting).unwrap_err(), message);
    }
    let monitored = "kind='elegoo-sdcp'\nprofile='resin'\nhost='127.0.0.1'\nbuild_volume=[1, 1, 1]";
    assert_eq!(
        read("printers", monitored).unwrap_err(),
        "Set build_volume only for printers that Print sends files to."
    );
}
