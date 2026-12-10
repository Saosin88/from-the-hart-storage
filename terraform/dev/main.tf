module "from_the_hart_storage" {
  source = "../modules/s3_cloudfront_secure_storage"

  domain_name                        = "dev-storage.fromthehart.tech"
  acm_certificate_arn                = data.terraform_remote_state.shared.outputs.acm_certificate_arn
  ssm_parameter_name_for_private_key = "/from-the-hart-tech-storage/dev/cloudfront-private-key"

  tags = {
    Domain      = "tech"
    Project     = "from-the-hart-storage"
    Environment = "dev"
    Terraform   = "true"
  }
}

module "from_the_hart_storage_notifications" {
  source      = "../modules/s3_notifications"
  bucket_id   = module.from_the_hart_storage.s3_bucket_name
  bucket_arn  = module.from_the_hart_storage.s3_bucket_arn
  name_prefix = "from-the-hart-storage-dev"
}

module "http_worker" {
  source = "../modules/lambda_and_logs"

  function_name       = "from-the-hart-storage-http-worker-dev"
  image_uri           = var.lambda_image_uri_http
  memory_size         = 256
  timeout             = 10
  role_arn            = data.terraform_remote_state.shared.outputs.from_the_hart_lambda_role_arn
  create_function_url = true
  log_retention_days  = 1

  environment_variables = {
    APP_ENVIRONMENT                     = "dev"
    RUST_LOG                            = "INFO"
    APP_TIMEZONE                        = "Africa/Johannesburg"
    APP_DYNAMODB_TABLE                  = module.dynamodb.table_name
    APP_S3_BUCKET                       = module.from_the_hart_storage.s3_bucket_name
    APP_CLOUDFRONT_KEY_PAIR_ID          = module.from_the_hart_storage.cloudfront_public_key_id
    APP_CLOUDFRONT_PRIVATE_KEY_SSM_PATH = module.from_the_hart_storage.ssm_private_key_parameter_name
    APP_CLOUDFRONT_DOMAIN               = "dev-storage.fromthehart.tech"
  }
}

module "thumbnail_queue" {
  source      = "../modules/thumbnail_queue"
  name_prefix = "from-the-hart-storage-dev"
}

module "maintenance_queue" {
  source      = "../modules/maintenance_queue"
  name_prefix = "from-the-hart-storage-dev"

  tags = {
    Domain      = "tech"
    Project     = "from-the-hart-storage"
    Environment = "dev"
    Terraform   = "true"
  }
}

module "sqs_worker" {
  source = "../modules/lambda_and_logs"

  function_name      = "from-the-hart-storage-sqs-worker-dev"
  image_uri          = var.lambda_image_uri_sqs
  memory_size        = 512
  timeout            = 300
  role_arn           = data.terraform_remote_state.shared.outputs.from_the_hart_lambda_role_arn
  log_retention_days = 1

  environment_variables = {
    APP_ENVIRONMENT         = "dev"
    RUST_LOG                = "INFO"
    APP_TIMEZONE            = "Africa/Johannesburg"
    APP_DYNAMODB_TABLE      = module.dynamodb.table_name
    APP_S3_BUCKET           = module.from_the_hart_storage.s3_bucket_name
    APP_THUMBNAIL_QUEUE_URL = module.thumbnail_queue.queue_url
    SWEEPER_ENABLED         = "false" # flip after the first verified end-to-end sweep
  }

  event_source_enabled         = true
  event_source_arn             = module.from_the_hart_storage_notifications.queue_arn
  event_source_batch_size      = 10
  event_source_batching_window = 30
  event_source_max_concurrency = 2

  secondary_event_source_enabled         = true
  secondary_event_source_arn             = module.thumbnail_queue.queue_arn
  secondary_event_source_batch_size      = 5
  secondary_event_source_batching_window = 5
  secondary_event_source_max_concurrency = 2

  tertiary_event_source_enabled         = true
  tertiary_event_source_arn             = module.maintenance_queue.queue_arn
  tertiary_event_source_batch_size      = 1
  tertiary_event_source_batching_window = 0
  tertiary_event_source_max_concurrency = 1
}


module "dynamodb" {
  source = "../modules/dynamodb"

  name = "from-the-hart-storage-dev"

  tags = {
    Domain      = "tech"
    Project     = "from-the-hart-storage"
    Environment = "dev"
    Terraform   = "true"
  }
}

# The sweeper has no data of its own; the message type is all it needs. The
# transformer keeps the raw EventBridge envelope away from the worker's parser.
resource "aws_cloudwatch_event_rule" "trash_sweep" {
  name                = "from-the-hart-storage-dev-trash-sweep"
  description         = "Hourly trigger for the expired-trash sweeper"
  schedule_expression = "rate(1 hour)"
}

resource "aws_cloudwatch_event_target" "trash_sweep" {
  rule      = aws_cloudwatch_event_rule.trash_sweep.name
  target_id = "trash-sweep-sqs"
  arn       = module.maintenance_queue.queue_arn

  input_transformer {
    input_paths = {}
    input_template = jsonencode({
      type = "purge_expired_trash"
    })
  }
}
