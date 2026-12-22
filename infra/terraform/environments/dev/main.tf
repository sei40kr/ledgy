provider "aws" {
  region = var.region
  default_tags {
    tags = { Project = "ledgy", Environment = "dev" }
  }
}

module "ledgy" {
  source              = "../../modules/ledgy"
  environment         = "dev"
  lambda_zip          = var.lambda_zip
  oauth_callback_urls = var.oauth_callback_urls
}
