use clap::{Args, ValueEnum};

use super::open_service;

use crate::client::{ApiMethod, Param};
use crate::environment::Environment;
use crate::error::BalomaError;
use crate::output::Output;
use crate::service::ApiRequestInput;
use crate::space::SpaceHost;

#[derive(Debug, Clone, ValueEnum)]
#[value(rename_all = "UPPERCASE")]
pub(crate) enum HttpMethod {
    Get,
    Post,
    Patch,
    Put,
    Delete,
}

impl HttpMethod {
    fn as_method(&self) -> ApiMethod {
        match self {
            Self::Get => ApiMethod::Get,
            Self::Post => ApiMethod::Post,
            Self::Patch => ApiMethod::Patch,
            Self::Put => ApiMethod::Put,
            Self::Delete => ApiMethod::Delete,
        }
    }
}

#[derive(Args)]
pub(crate) struct ApiArgs {
    /// API のパス(/api/v2/ からの相対パス。例: /users、/projects/PROJ/categories)
    pub path: String,

    /// HTTP メソッド(既定 GET)
    #[arg(
        short = 'X',
        long,
        default_value = "GET",
        value_enum,
        ignore_case = true
    )]
    pub method: HttpMethod,

    /// パラメータ(`名前=値`、繰り返し指定可)
    #[arg(short = 'f', num_args = 1)]
    pub params: Vec<String>,

    /// 対象のスペース(ホスト名または URL。使えるスペースが複数あるときは必須)
    #[arg(long, value_name = super::SPACE_VALUE_NAME, value_parser = super::parse_space_host)]
    pub space: Option<SpaceHost>,
}

pub(super) async fn run(
    args: ApiArgs,
    env: &Environment,
    output: &Output,
) -> Result<(), BalomaError> {
    let services = open_service(env, output)?;
    let service = services.for_api(args.space.as_ref())?;
    let params = parse_api_params(&args.params)?;
    let response = service
        .api_request(ApiRequestInput {
            method: args.method.as_method(),
            path: args.path,
            params,
        })
        .await?;
    output.write_api_response(&response)
}

fn parse_api_params(params: &[String]) -> Result<Vec<Param>, BalomaError> {
    let mut result = Vec::with_capacity(params.len());
    for param in params {
        let (key, value) = param.split_once('=').ok_or_else(|| {
            BalomaError::invalid_request(
                format!("パラメータの書式が不正です: {param}"),
                Some("-f \"名前=値\" の形式で指定してください".to_string()),
            )
        })?;
        if key.is_empty() {
            return Err(BalomaError::invalid_request(
                format!("パラメータの書式が不正です: {param}"),
                Some("-f \"名前=値\" の形式で指定してください".to_string()),
            ));
        }
        result.push(Param::new(key, value));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use crate::cli::Cli;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        crate::cli::parse_from(args).map(|(cli, _)| cli)
    }

    #[test]
    fn accepts_lowercase_method() {
        let cli = parse(&["baloma", "api", "-X", "post", "/users"]).unwrap();
        let crate::cli::Command::Api(args) = cli.command else {
            panic!("api サブコマンドであるべき");
        };
        assert!(matches!(args.method, super::HttpMethod::Post));
    }

    #[test]
    fn rejects_unknown_method() {
        let result = parse(&["baloma", "api", "-X", "HEAD", "/users"]);
        assert!(result.is_err(), "未知のメソッドは拒否されるべき");
    }

    #[test]
    fn accepts_repeated_params() {
        let cli = parse(&[
            "baloma",
            "api",
            "/issues",
            "-f",
            "statusId[]=1",
            "-f",
            "statusId[]=2",
        ])
        .unwrap();
        let crate::cli::Command::Api(args) = cli.command else {
            panic!("api サブコマンドであるべき");
        };
        assert_eq!(
            args.params,
            vec!["statusId[]=1".to_string(), "statusId[]=2".to_string()]
        );
    }

    #[test]
    fn rejects_param_without_equals() {
        let cli = parse(&["baloma", "api", "/users", "-f", "badparam"]);
        assert!(cli.is_ok(), "CLI の構文解析自体は成功するべき");
        let crate::cli::Command::Api(args) = cli.unwrap().command else {
            panic!("api サブコマンドであるべき");
        };
        let err = super::parse_api_params(&args.params).unwrap_err();
        assert!(err.message.contains("パラメータの書式が不正です: badparam"));
        assert_eq!(
            err.hint.as_deref(),
            Some("-f \"名前=値\" の形式で指定してください")
        );
    }

    #[test]
    fn accepts_empty_param_value() {
        let cli = parse(&["baloma", "api", "/users", "-f", "name="]).unwrap();
        let crate::cli::Command::Api(args) = cli.command else {
            panic!("api サブコマンドであるべき");
        };
        let params = super::parse_api_params(&args.params).unwrap();
        assert_eq!(params[0].key, "name");
        assert_eq!(params[0].value, "");
    }
}
