pub mod filedata;
pub use filedata::{FileData, Payload};

progenitor::generate_api!(spec = "../manager/openapi.json", interface = Builder);
