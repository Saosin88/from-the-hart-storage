output "queue_url" {
  value = aws_sqs_queue.maintenance.id
}

output "queue_arn" {
  value = aws_sqs_queue.maintenance.arn
}

output "dlq_arn" {
  value = aws_sqs_queue.dlq.arn
}
