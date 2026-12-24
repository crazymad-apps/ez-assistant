//! 插件包的 Host 文件边界。只检查和准备字节，安装事实由 Runtime 与 Store 持有。

mod archive;
mod capabilities;
pub(crate) mod config_files;
mod files;
mod icon;
mod manifest;
mod paths;

pub(crate) use archive::{ArchiveFormat, prepare_archive_with_cancel};
pub(crate) use files::HostPluginFiles;

pub(crate) use icon::validate_icon as validate_icon_bytes;
pub(crate) use manifest::{PluginManifest, plugin_name};
pub(crate) use paths::PluginPaths;

use thiserror::Error;

#[derive(Debug, Error)]
pub(crate) enum PackageError {
    #[error("当前平台（{current}）暂不支持该插件包")]
    UnsupportedPlatform {
        current: String,
        supported: Vec<String>,
    },
    #[error("当前客户端版本（{current}）低于该插件包要求的最低版本（{required}）")]
    UnsupportedHostVersion { required: String, current: String },
    #[error("插件包不符合格式或安全规则")]
    Invalid,
    #[error("插件包超过大小或条目限制")]
    TooLarge,
    #[error("插件包校验已取消")]
    Cancelled,
    #[error("插件包文件不可用")]
    Io(#[from] std::io::Error),
}

pub(crate) type Result<T> = std::result::Result<T, PackageError>;

#[cfg(test)]
mod tests;
