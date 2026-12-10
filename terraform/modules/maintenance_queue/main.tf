resource "aws_sqs_queue" "maintenance" {
  name                       = "${var.name_prefix}-maintenance"
  visibility_timeout_seconds = 360
  message_retention_seconds  = 86400
  redrive_policy = jsonencode({
    deadLetterTargetArn = aws_sqs_queue.dlq.arn
    maxReceiveCount     = var.max_receive_count
  })

  tags = var.tags
}

resource "aws_sqs_queue" "dlq" {
  name                       = "${var.name_prefix}-maintenance-dlq"
  message_retention_seconds  = 1209600 # 14 days
  visibility_timeout_seconds = 360
  tags                       = var.tags
}

# The hourly cron is the only producer; the scheduler role (trash_sweep module)
# carries the `sqs:SendMessage` grant, so no queue policy is needed here.

resource "aws_cloudwatch_metric_alarm" "dlq_depth" {
  alarm_name          = "${var.name_prefix}-maintenance-dlq-not-empty"
  alarm_description   = "Trash-sweeper poison messages reached the DLQ — inspect and redrive."
  namespace           = "AWS/SQS"
  metric_name         = "ApproximateNumberOfMessagesVisible"
  statistic           = "Maximum"
  comparison_operator = "GreaterThanThreshold"
  threshold           = 0
  period              = 300
  evaluation_periods  = 1
  treat_missing_data  = "notBreaching"
  dimensions          = { QueueName = aws_sqs_queue.dlq.name }
  tags                = var.tags
}
