resource "aws_dynamodb_table" "table" {
  name         = var.name
  billing_mode = "PAY_PER_REQUEST"

  hash_key  = "PK"
  range_key = "SK"

  attribute {
    name = "PK"
    type = "S"
  }
  attribute {
    name = "SK"
    type = "S"
  }

  attribute {
    name = "GSI1PK"
    type = "S"
  }
  attribute {
    name = "GSI1SK"
    type = "S"
  }

  attribute {
    name = "GSI2PK"
    type = "S"
  }
  attribute {
    name = "GSI2SK"
    type = "S"
  }

  attribute {
    name = "GSI3PK"
    type = "S"
  }
  attribute {
    name = "GSI3SK"
    type = "S"
  }

  attribute {
    name = "GSI4PK"
    type = "S"
  }
  attribute {
    name = "GSI4SK"
    type = "S"
  }

  # NOTE: AWS provider 6.20.0 marks `hash_key`/`range_key` as deprecated
  # ("Use key_schema instead") but does NOT yet support `key_schema` blocks in
  # `global_secondary_index` ("Blocks of type key_schema are not expected here"),
  # so inline `hash_key`/`range_key` is the only working syntax. The deprecation
  # is premature — upgrade the provider to a version that actually supports GSI
  # `key_schema` blocks to clear the warnings.

  # children-index — owner-agnostic browse (PARENT#{parent_id}).
  global_secondary_index {
    name               = "children-index"
    hash_key           = "GSI1PK"
    range_key          = "GSI1SK"
    projection_type    = "INCLUDE"
    non_key_attributes = local.list_projection
  }

  # media-index — sparse, timeline of images/videos (OWNER#{owner_id}#MEDIA).
  global_secondary_index {
    name               = "media-index"
    hash_key           = "GSI2PK"
    range_key          = "GSI2SK"
    projection_type    = "INCLUDE"
    non_key_attributes = local.list_projection
  }

  # shared-with-me-index — sparse, grants received (RECIPIENT#{recipient_id}).
  global_secondary_index {
    name               = "shared-with-me-index"
    hash_key           = "GSI3PK"
    range_key          = "GSI3SK"
    projection_type    = "INCLUDE"
    non_key_attributes = local.grant_projection
  }

  # trash-index — sparse, soft-deleted items (TRASH#{owner_id}).
  global_secondary_index {
    name               = "trash-index"
    hash_key           = "GSI4PK"
    range_key          = "GSI4SK"
    projection_type    = "INCLUDE"
    non_key_attributes = local.list_projection
  }

  point_in_time_recovery {
    enabled = true
  }

  tags = var.tags
}

locals {
  # List-level fields only — media_metadata stays in the base item (design §4.5).
  # Enough to rebuild a list item from a GSI row: identity, location, ordering,
  # and the flags the handlers filter on. media_metadata stays in the base item.
  list_projection = [
    "item_id",
    "parent_id",
    "name",
    "kind",
    "owner_id",
    "size_bytes",
    "media_type",
    "content_type",
    "created_date",
    "sort_date",
    "thumbnail_ready",
    "trash",
  ]

  grant_projection = [
    "owner_id",
    "recipient_id",
    "scope_type",
    "scope_id",
    "permission",
    "created_date",
  ]
}
