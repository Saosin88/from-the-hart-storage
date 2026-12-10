# The sweep message has no data of its own; the message type is all the worker
# needs. `input` emits exactly `{"type":"purge_expired_trash"}`.

# Scheduler assumes this role to deliver to the queue. Unlike the legacy rule's
# service-principal resource policy, Scheduler has no service-linked role for
# SQS targets, so a per-schedule role is required.
resource "aws_iam_role" "scheduler" {
  name = "${var.name_prefix}-trash-sweep-scheduler"

  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect    = "Allow"
      Principal = { Service = "scheduler.amazonaws.com" }
      Action    = "sts:AssumeRole"
    }]
  })

  tags = var.tags
}

resource "aws_iam_policy" "send" {
  name = "${var.name_prefix}-trash-sweep-send"

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect   = "Allow"
      Action   = ["sqs:SendMessage"]
      Resource = [var.queue_arn]
    }]
  })

  tags = var.tags
}

resource "aws_iam_role_policy_attachment" "send" {
  role       = aws_iam_role.scheduler.name
  policy_arn = aws_iam_policy.send.arn
}

resource "aws_scheduler_schedule" "sweep" {
  name                = "${var.name_prefix}-trash-sweep"
  group_name          = "default"
  schedule_expression = "rate(1 hours)"

  flexible_time_window {
    mode = "OFF"
  }

  target {
    arn      = var.queue_arn
    role_arn = aws_iam_role.scheduler.arn
    input    = jsonencode({ type = "purge_expired_trash" })
  }
}
