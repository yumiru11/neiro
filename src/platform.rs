//! 平台身份配置：标准版（Standard）与酷狗概念版（Lite）。
//!
//! 重要约束：两套平台的 `appid`、签名盐、`key` 盐与登录 token **均不通用**。
//! 会话文件按平台隔离持久化，绝不用标准版 token 去请求概念版接口，反之亦然。

use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

pub const WEB_SALT: &str = "NVPh5oo715z5DIWAeQlhMDsWXXQV4hwt";
pub const SRCAPPID: u32 = 2919;
pub const USER_AGENT: &str = "Android15-1070-11083-46-0-DiscoveryDRADProtocol-wifi";

pub const STANDARD_RSA_PEM: &str = "-----BEGIN PUBLIC KEY-----\nMIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDIAG7QOELSYoIJvTFJhMpe1s/gbjDJX51HBNnEl5HXqTW6lQ7LC8jr9fWZTwusknp+sVGzwd40MwP6U5yDE27M/X1+UR4tvOGOqp94TJtQ1EPnWGWXngpeIW5GxoQGao1rmYWAu6oi1z9XkChrsUdC6DJE5E221wf/4WLFxwAtRQIDAQAB\n-----END PUBLIC KEY-----";

pub const LITE_RSA_PEM: &str = "-----BEGIN PUBLIC KEY-----\nMIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDECi0Np2UR87scwrvTr72L6oO01rBbbBPriSDFPxr3Z5syug0O24QyQO8bg27+0+4kBzTBTBOZ/WWU0WryL1JSXRTXLgFVxtzIY41Pe7lPOgsfTCn5kZcvKhYKJesKnnJDNr5/abvTGf+rHG3YRwsCHcQ08/q6ifSioBszvb3QiwIDAQAB\n-----END PUBLIC KEY-----";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    /// 酷狗音乐标准版 Android 客户端身份
    #[default]
    Standard,
    /// 酷狗概念版（Lite / youth）Android 客户端身份
    Lite,
}

impl Platform {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Lite => "lite",
        }
    }

    /// 按当前语言返回官方 App 的展示名称。
    pub fn app_name(self) -> &'static str {
        self.app_name_lang(crate::i18n::language())
    }

    /// 按指定语言返回官方 App 的展示名称。
    pub fn app_name_lang(self, lang: crate::i18n::Language) -> &'static str {
        match self {
            Self::Standard => crate::t_lang_static!(lang, "platform.app_name.standard"),
            Self::Lite => crate::t_lang_static!(lang, "platform.app_name.lite"),
        }
    }

    pub const fn appid(self) -> u32 {
        match self {
            Self::Standard => 1005,
            Self::Lite => 3116,
        }
    }

    pub const fn clientver(self) -> u32 {
        match self {
            Self::Standard => 20489,
            Self::Lite => 11440,
        }
    }

    pub const fn android_salt(self) -> &'static str {
        match self {
            Self::Standard => "OIlwieks28dk2k092lksi2UIkp",
            Self::Lite => "LnT6xpN3khm36zse0QzvmgTZ3waWdRSA",
        }
    }

    pub const fn key_salt(self) -> &'static str {
        match self {
            Self::Standard => "57ae12eb6890223e355ccfcb74edf70d",
            Self::Lite => "185672dd44712f60bb1736df5a377e82",
        }
    }

    pub const fn rsa_pem(self) -> &'static str {
        match self {
            Self::Standard => STANDARD_RSA_PEM,
            Self::Lite => LITE_RSA_PEM,
        }
    }

    pub const fn pid(self) -> u32 {
        match self {
            Self::Standard => 2,
            Self::Lite => 411,
        }
    }

    pub const fn page_id(self) -> u64 {
        match self {
            Self::Standard => 151_369_488,
            Self::Lite => 967_177_915,
        }
    }

    pub const fn ppage_id(self) -> &'static str {
        match self {
            Self::Standard => "463467626,350369493,788954147",
            Self::Lite => "356753938,823673182,967485191",
        }
    }

    /// Token 续期 `p3` 固定 AES-256 key/iv（ASCII 字符串）。
    pub const fn p3_aes(self) -> (&'static str, &'static str) {
        match self {
            Self::Standard => ("90b8382a1bb4ccdcf063102053fd75b8", "f063102053fd75b8"),
            Self::Lite => ("c24f74ca2820225badc01946dba4fdf7", "adc01946dba4fdf7"),
        }
    }
}

impl std::fmt::Display for Platform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Platform {
    type Err = crate::error::Error;

    fn from_str(s: &str) -> crate::error::Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "standard" | "std" => Ok(Self::Standard),
            "lite" | "concept" | "youth" => Ok(Self::Lite),
            other => Err(crate::error::Error::InvalidArgument(
                crate::tf!("platform.unknown", "value" => other),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_ids_are_isolated() {
        assert_ne!(Platform::Standard.appid(), Platform::Lite.appid());
        assert_ne!(
            Platform::Standard.android_salt(),
            Platform::Lite.android_salt()
        );
        assert_ne!(Platform::Standard.key_salt(), Platform::Lite.key_salt());
        assert_eq!("lite".parse::<Platform>().unwrap(), Platform::Lite);
        assert_eq!(Platform::Lite.app_name(), "酷狗概念版 App");
    }
}
