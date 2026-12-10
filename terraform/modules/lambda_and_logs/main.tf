resource "aws_lambda_function" "this" {
  function_name = var.function_name
  package_type  = "Image"
  image_uri     = var.image_uri
  memory_size   = var.memory_size
  timeout       = var.timeout
  role          = var.role_arn

  architectures = ["x86_64"]

  environment {
    variables = var.environment_variables
  }
}

resource "aws_lambda_function_url" "this" {
  count = var.create_function_url ? 1 : 0

  function_name      = aws_lambda_function.this.function_name
  authorization_type = var.function_url_authorization_type

  depends_on = [
    aws_lambda_function.this,
  ]
}

resource "aws_cloudwatch_log_group" "this" {
  name              = "/aws/lambda/${aws_lambda_function.this.function_name}"
  retention_in_days = var.log_retention_days
}

resource "aws_lambda_event_source_mapping" "this" {
  count = var.event_source_enabled ? 1 : 0

  event_source_arn = var.event_source_arn
  function_name    = aws_lambda_function.this.arn

  batch_size                         = var.event_source_batch_size
  maximum_batching_window_in_seconds = var.event_source_batching_window

  function_response_types = ["ReportBatchItemFailures"]

  scaling_config {
    maximum_concurrency = var.event_source_max_concurrency
  }
}

resource "aws_lambda_event_source_mapping" "secondary" {
  count = var.secondary_event_source_enabled ? 1 : 0

  event_source_arn = var.secondary_event_source_arn
  function_name    = aws_lambda_function.this.arn

  batch_size                         = var.secondary_event_source_batch_size
  maximum_batching_window_in_seconds = var.secondary_event_source_batching_window

  function_response_types = ["ReportBatchItemFailures"]

  scaling_config {
    maximum_concurrency = var.secondary_event_source_max_concurrency
  }
}

# One sweep per cron tick: batch 1 keeps a single message per invocation; the
# sweeper is idempotent, so two concurrent invocations are safe. (AWS requires
# scaling_config.maximum_concurrency >= 2, so the floor applies.)
resource "aws_lambda_event_source_mapping" "tertiary" {
  count = var.tertiary_event_source_enabled ? 1 : 0

  event_source_arn = var.tertiary_event_source_arn
  function_name    = aws_lambda_function.this.arn

  batch_size                         = var.tertiary_event_source_batch_size
  maximum_batching_window_in_seconds = var.tertiary_event_source_batching_window

  function_response_types = ["ReportBatchItemFailures"]

  scaling_config {
    maximum_concurrency = var.tertiary_event_source_max_concurrency
  }
}
