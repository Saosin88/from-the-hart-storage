variable "name_prefix" {
  description = "Name prefix for the thumbnails queue and its DLQ"
  type        = string
}

variable "max_receive_count" {
  description = "Deliveries before a thumbnail job goes to the DLQ"
  type        = number
  default     = 3
}
