use opendal::Operator;
use std::sync::LazyLock;

use crate::storage::Storage;

pub static APP_STORAGE: LazyLock<Storage> = LazyLock::new(|| {
    let op = Operator::via_iter("fs", [("root".into(), "./tmp/temps/".into())])
        .expect("Failed to initialize storage");
    Storage::from_op(op)
});

pub static ARCHIVE_STORAGE: LazyLock<Storage> = LazyLock::new(|| {
    let op = Operator::via_iter("fs", [("root".into(), "./tmp/archives/".into())])
        .expect("Failed to initialize storage");
    Storage::from_op(op)
});
