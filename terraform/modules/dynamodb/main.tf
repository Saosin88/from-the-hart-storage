resource "aws_dynamodb_table" "table" {
  name         = var.name
  billing_mode = "PAY_PER_REQUEST"

  # Table-level `key_schema` does not exist in the AWS provider, so the primary
  # key stays inline; GSIs use `key_schema` blocks (provider 6.75.0+).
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

  # children-index — owner-agnostic browse (PARENT#{parent_id}).
  global_secondary_index {
    name = "children-index"
    key_schema {
      attribute_name = "GSI1PK"
      key_type       = "HASH"
    }
    key_schema {
      attribute_name = "GSI1SK"
      key_type       = "RANGE"
    }
    projection_type    = "INCLUDE"
    non_key_attributes = local.list_projection
  }

  # media-index — sparse, timeline of images/videos (OWNER#{owner_id}#MEDIA).
  global_secondary_index {
    name = "media-index"
    key_schema {
      attribute_name = "GSI2PK"
      key_type       = "HASH"
    }
    key_schema {
      attribute_name = "GSI2SK"
      key_type       = "RANGE"
    }
    projection_type    = "INCLUDE"
    non_key_attributes = local.list_projection
  }

  # shared-with-me-index — sparse, grants received (RECIPIENT#{recipient_id}).
  global_secondary_index {
    name = "shared-with-me-index"
    key_schema {
      attribute_name = "GSI3PK"
      key_type       = "HASH"
    }
    key_schema {
      attribute_name = "GSI3SK"
      key_type       = "RANGE"
    }
    projection_type    = "INCLUDE"
    non_key_attributes = local.grant_projection
  }

  # trash-index — sparse, soft-deleted items (TRASH#{owner_id}).
  global_secondary_index {
    name = "trash-index"
    key_schema {
      attribute_name = "GSI4PK"
      key_type       = "HASH"
    }
    key_schema {
      attribute_name = "GSI4SK"
      key_type       = "RANGE"
    }
    projection_type    = "INCLUDE"
    non_key_attributes = local.list_projection
  }

  point_in_time_recovery {
    enabled = true
  }

  # INTENT records carry `ttl` in epoch seconds and expire on their own; trashed
  # ITEMs deliberately do not (the sweeper owns their bytes) — ADR-H10.
  ttl {
    attribute_name = "ttl"
    enabled        = true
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
    "thumbnail_state",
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
