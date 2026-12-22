terraform {
  required_providers {
    # Zips handler.py at plan time. No configuration, so callers do not pass it in.
    archive = {
      source  = "hashicorp/archive"
      version = ">= 2.0"
    }

    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
}
