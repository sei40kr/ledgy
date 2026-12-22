variable "region" {
  type    = string
  default = "ap-northeast-1"
}

variable "lambda_zip" {
  description = "The bootstrap.zip that `cargo lambda build --release --x86-64 --output-format zip` writes."
  type        = string
  default     = "../../../../target/lambda/mcp-app-aws-lambda/bootstrap.zip"
}

variable "oauth_callback_urls" {
  description = "Redirect URIs of the MCP clients allowed to sign in."
  type        = list(string)
  default     = ["https://claude.ai/api/mcp/auth_callback", "https://claude.com/api/mcp/auth_callback"]
}
