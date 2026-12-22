provider "aws" {
  region = var.region
  default_tags {
    tags = { Project = "ledgy", Environment = "prd" }
  }
}

module "ledgy" {
  source              = "../../modules/ledgy"
  environment         = "prd"
  lambda_zip          = var.lambda_zip
  oauth_callback_urls = var.oauth_callback_urls
}
