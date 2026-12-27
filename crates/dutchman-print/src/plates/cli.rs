//! CLI entry points, handled before backend construction for the offline preview command.
use super::{Bed, Settings};
use crate::backend::{Backend, Options};
use clap::{Args, Subcommand};
use std::path::{Path, PathBuf};

#[derive(Args)]
pub struct Flags {
    #[command(subcommand)]
    pub command: Command,
}
#[derive(Subcommand)]
pub enum Command {
    /// Draw an offline top view; runs no slicer and contacts no printer.
    Preview(Preview),
}
#[derive(Args)]
pub struct Preview {
    #[command(flatten)]
    pub plate: Prepare,
    #[arg(long)]
    pub output: PathBuf,
}
#[derive(Args)]
pub struct Prepare {
    #[arg(required=true, num_args=1..)]
    pub files: Vec<PathBuf>,
    #[arg(long)]
    pub printer: String,
    #[arg(long,default_value_t=1, conflicts_with="fill_plate",value_parser=clap::value_parser!(u16).range(1..=200))]
    pub per_plate: u16,
    #[arg(long)]
    pub fill_plate: bool,
    #[arg(long, default_value_t = 2.0)]
    pub spacing: f64,
    #[arg(long)]
    pub brim_width: Option<f64>,
    #[arg(long, default_value_t = 5.0)]
    pub margin: f64,
}
impl Prepare {
    pub fn settings(&self) -> Settings {
        Settings {
            per_plate: usize::from(self.per_plate),
            fill_plate: self.fill_plate,
            spacing: self.spacing,
            brim_width: self.brim_width.unwrap_or(0.0),
            brim_width_source: None,
            margin: self.margin,
        }
    }
}

pub async fn run_preview(flags: &Flags, config: &crate::config::Config) -> Result<(), String> {
    let Command::Preview(flags) = &flags.command;
    let printer = config
        .printers
        .iter()
        .find(|p| p.id == flags.plate.printer)
        .ok_or("Choose a configured printer id.")?;
    let bed = Bed::of(printer)?;
    let setup = config
        .slicer_for(printer)
        .ok()
        .map(|s| (s.clone(), printer.clone()));
    let settings = super::brim::resolve(
        flags.plate.settings(),
        flags.plate.brim_width,
        flags.plate.files.len(),
        setup,
        Options::default(),
    )
    .await?;
    let files = flags.plate.files.clone();
    let out = flags.output.clone();
    tokio::task::spawn_blocking(move || {
        let (models, layout) = super::compose(&files, &bed, &settings)?;
        super::preview(&out, &models, &layout)
    })
    .await
    .map_err(|_| "Cannot draw the plate. Use simpler models.".to_string())?
}

/// Prepares a tracked local job. This function has no start or machine-control call.
pub async fn prepare(
    flags: &Prepare,
    backend: &dyn Backend,
    data: &Path,
) -> Result<crate::backend::Job, crate::backend::Error> {
    use crate::backend::Error;
    let bed = backend.plate_bed(&flags.printer)?;
    let settings = super::brim::resolve(
        flags.settings(),
        flags.brim_width,
        flags.files.len(),
        backend.plate_slicer(&flags.printer),
        Options::default(),
    )
    .await
    .map_err(Error::Refused)?;
    dutchman_serve::prepare_data_dir(data).map_err(|_| Error::NotSaved)?;
    let storage = crate::StorageConfig::default();
    dutchman_serve::hardening::check_storage(data, storage.max_data, storage.min_free)
        .map_err(|_| Error::NotSaved)?;
    let id = crate::new_job_id().map_err(Error::Failed)?;
    let dir = crate::job_dir(data, &id).map_err(|s| Error::Failed(s.into()))?;
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&dir).map_err(|_| Error::NotSaved)?;
    let output = dir.join("input.3mf");
    let layout = super::compose_file(flags.files.clone(), bed, settings, output.clone())
        .await
        .map_err(Error::Refused)?;
    let options = Options {
        name: Some(format!("Plate with {} parts", layout.parts)),
        ..Options::default()
    };
    backend
        .prepare(&id, &output, &flags.printer, options)
        .await?;
    backend.job(&id).await
}
