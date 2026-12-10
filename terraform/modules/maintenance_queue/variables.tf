variable "name_prefix" {
  description = "Name prefix for the maintenance queue and its DLQ"
  type        = string
}

variable "max_receive_count" {
  description = "Deliveries before a sweep message goes to the DLQ"
  type        = number
  default     = 3
}

variable "tags" {
  description = "Tags applied to every resource in this module"
  type        = map(string)
  default     = {}
}
