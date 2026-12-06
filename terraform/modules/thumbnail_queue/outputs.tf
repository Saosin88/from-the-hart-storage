output "queue_url" {
  value = aws_sqs_queue.thumbnails.id
}

output "queue_arn" {
  value = aws_sqs_queue.thumbnails.arn
}

output "dlq_arn" {
  value = aws_sqs_queue.dlq.arn
}
