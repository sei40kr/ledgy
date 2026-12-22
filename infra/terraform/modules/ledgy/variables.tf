variable "environment" {
  description = "Names the stack's resources ledgy-<environment>, such as dev or prd."
  type        = string
}

variable "lambda_zip" {
  description = "The bootstrap.zip that `cargo lambda build --release --x86-64 --output-format zip` writes."
  type        = string
}

variable "oauth_callback_urls" {
  description = "Redirect URIs of the MCP clients allowed to sign in."
  type        = list(string)
}
