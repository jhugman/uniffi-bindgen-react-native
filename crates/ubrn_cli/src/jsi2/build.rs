/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
use anyhow::Result;
use camino::Utf8PathBuf;
use clap::{Args, Subcommand};

use crate::{
    config::ProjectConfig,
    jsi2::{android::Jsi2AndroidBuildArgs, ios::Jsi2IosBuildArgs},
};

/// `ubrn build jsi2 {android,ios}`: the crate as the shared library the player
/// loads. Sits under `build` like every other flavour; `--and-generate` runs
/// `generate jsi2 all` on the result through the same path v1 uses.
#[derive(Args, Debug)]
pub(crate) struct BuildArgs {
    #[clap(subcommand)]
    cmd: Jsi2BuildCmd,
}

#[derive(Debug, Subcommand)]
enum Jsi2BuildCmd {
    /// lib<name>.so per ABI into android/src/main/jniLibs
    Android(Jsi2AndroidBuildArgs),
    /// <name>.framework per platform, combined into ios/<name>.xcframework
    Ios(Jsi2IosBuildArgs),
}

impl BuildArgs {
    pub(crate) fn build(&self) -> Result<Vec<Utf8PathBuf>> {
        match &self.cmd {
            Jsi2BuildCmd::Android(a) => a.build(),
            Jsi2BuildCmd::Ios(i) => i.build(),
        }
    }

    pub(crate) fn project_config(&self) -> Result<ProjectConfig> {
        match &self.cmd {
            Jsi2BuildCmd::Android(a) => a.project_config(),
            Jsi2BuildCmd::Ios(i) => i.project_config(),
        }
    }

    pub(crate) fn and_generate(&self) -> bool {
        match &self.cmd {
            Jsi2BuildCmd::Android(a) => a.common_args.and_generate,
            Jsi2BuildCmd::Ios(i) => i.common_args.and_generate,
        }
    }

    pub(crate) fn async_delivery(&self) -> bool {
        match &self.cmd {
            Jsi2BuildCmd::Android(a) => a.async_delivery,
            Jsi2BuildCmd::Ios(i) => i.async_delivery,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct TestCli {
        #[clap(flatten)]
        args: BuildArgs,
    }

    #[test]
    fn build_async_needs_and_generate() {
        for platform in ["ios", "android"] {
            let cli = TestCli::try_parse_from(["test", platform, "--and-generate", "--async"])
                .unwrap_or_else(|e| panic!("{platform}: {e}"));
            assert!(cli.args.async_delivery(), "{platform}");

            let cli = TestCli::try_parse_from(["test", platform, "--and-generate"])
                .unwrap_or_else(|e| panic!("{platform}: {e}"));
            assert!(!cli.args.async_delivery(), "{platform}");

            // `--async` shapes the bindings `--and-generate` writes; alone it
            // would do nothing.
            assert!(
                TestCli::try_parse_from(["test", platform, "--async"]).is_err(),
                "{platform}"
            );
        }
    }
}
