variable "name_prefix" {
  description = "Name prefix for the sweep rule"
  type        = string
}

variable "queue_arn" {
  description = "SQS queue ARN the sweep rule targets"
  type        = string
}

variable "tags" {
  description = "Tags applied to every resource in this module"
  type        = map(string)
  default     = {}
}
