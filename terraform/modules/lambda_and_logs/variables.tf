variable "function_name" {
  description = "Lambda function name"
  type        = string
}

variable "image_uri" {
  description = "ECR image URI for the Lambda function"
  type        = string
}

variable "memory_size" {
  description = "Lambda function memory size in MB"
  type        = number
  default     = 256
}

variable "timeout" {
  description = "Lambda function timeout in seconds"
  type        = number
  default     = 10
}

variable "role_arn" {
  description = "IAM role ARN for the Lambda function"
  type        = string
}

variable "environment_variables" {
  description = "Environment variables for the Lambda function"
  type        = map(string)
  default     = {}
}

variable "log_retention_days" {
  description = "CloudWatch log retention in days"
  type        = number
  default     = 1
}

variable "create_function_url" {
  description = "Whether to create a Lambda function URL"
  type        = bool
  default     = false
}

variable "function_url_authorization_type" {
  description = "Authorization type for function URL (NONE or AWS_IAM)"
  type        = string
  default     = "AWS_IAM"
}

variable "event_source_arn" {
  description = "ARN of the event source (e.g., SQS queue) for event source mapping"
  type        = string
  default     = null
}

variable "event_source_batch_size" {
  description = "Batch size for event source mapping"
  type        = number
  default     = 10
}

variable "event_source_batching_window" {
  description = "Maximum batching window in seconds for event source mapping"
  type        = number
  default     = 30
}

variable "event_source_max_concurrency" {
  description = "Maximum concurrency for event source mapping"
  type        = number
  default     = 2
}

variable "event_source_enabled" {
  description = "Whether to create the primary event source mapping. `count` needs a plan-time-known value, and an ARN from a resource created in the same apply is unknown, so this cannot be inferred from event_source_arn."
  type        = bool
  default     = false
}

variable "secondary_event_source_arn" {
  description = "ARN of a second event source (e.g., a thumbnail SQS queue) for an additional event source mapping"
  type        = string
  default     = null
}

variable "secondary_event_source_enabled" {
  description = "Whether to create the secondary event source mapping. `count` needs a plan-time-known value, and an ARN from a resource created in the same apply is unknown, so this cannot be inferred from secondary_event_source_arn."
  type        = bool
  default     = false
}

variable "secondary_event_source_batch_size" {
  description = "Batch size for the secondary event source mapping"
  type        = number
  default     = 10
}

variable "secondary_event_source_batching_window" {
  description = "Maximum batching window in seconds for the secondary event source mapping"
  type        = number
  default     = 30
}

variable "secondary_event_source_max_concurrency" {
  description = "Maximum concurrency for the secondary event source mapping"
  type        = number
  default     = 2
}

variable "tertiary_event_source_arn" {
  description = "ARN of a third event source (e.g., the maintenance SQS queue) for an additional event source mapping"
  type        = string
  default     = null
}

variable "tertiary_event_source_enabled" {
  description = "Whether to create the tertiary event source mapping. `count` needs a plan-time-known value, and an ARN from a resource created in the same apply is unknown, so this cannot be inferred from tertiary_event_source_arn."
  type        = bool
  default     = false
}

variable "tertiary_event_source_batch_size" {
  description = "Batch size for the tertiary event source mapping"
  type        = number
  default     = 1
}

variable "tertiary_event_source_batching_window" {
  description = "Maximum batching window in seconds for the tertiary event source mapping"
  type        = number
  default     = 0
}

variable "tertiary_event_source_max_concurrency" {
  description = "Maximum concurrency for the tertiary event source mapping"
  type        = number
  default     = 1
}
