macro_rules! dlog {
    ($($arg:tt)*) => {
        if std::env::var_os("PINGGRID_DEBUG").is_some() {
            eprintln!($($arg)*);
        }
    };
}
pub(crate) use dlog;
