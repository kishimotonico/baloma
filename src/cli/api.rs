use clap::{Args, ValueEnum};

use super::CLI_HELP_TEMPLATE;

use crate::error::BalomaError;
use crate::output::{Output, OutputFormat};
use crate::service::{ApiParameter, ApiRequestInput, Service};

#[derive(Debug, Clone, ValueEnum)]
#[value(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Post,
    Patch,
    Put,
    Delete,
}

impl HttpMethod {
    fn as_method(&self) -> reqwest::Method {
        match self {
            Self::Get => reqwest::Method::GET,
            Self::Post => reqwest::Method::POST,
            Self::Patch => reqwest::Method::PATCH,
            Self::Put => reqwest::Method::PUT,
            Self::Delete => reqwest::Method::DELETE,
        }
    }
}

#[derive(Args)]
#[command(
    help_template = CLI_HELP_TEMPLATE,
    disable_help_flag = true,
    next_help_heading = "オプション"
)]
pub struct ApiArgs {
    /// API のパス(/api/v2/ からの相対パス。例: /users、/projects/PROJ/categories)
    #[arg(help_heading = "引数")]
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
}

pub async fn run(args: ApiArgs, format: OutputFormat) -> Result<i32, BalomaError> {
    let output = Output::new(format);
    api_request(args, &output).await.map(|_| 0)
}

async fn api_request(args: ApiArgs, output: &Output) -> Result<(), BalomaError> {
    let service = Service::from_config()?;
    let params = parse_api_params(&args.params)?;
    let response = service
        .api_request(ApiRequestInput {
            method: args.method.as_method(),
            path: args.path,
            params,
        })
        .await?;
    output.write_api_response(&response)?;
    Ok(())
}

fn parse_api_params(params: &[String]) -> Result<Vec<ApiParameter>, BalomaError> {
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
        result.push(ApiParameter {
            name: key.to_string(),
            value: value.to_string(),
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use crate::cli::Cli;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(args)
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
        assert_eq!(params[0].name, "name");
        assert_eq!(params[0].value, "");
    }
}
