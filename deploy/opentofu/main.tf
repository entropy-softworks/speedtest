# The speed test's names (deploy/ansible/roles/speedtest_gateway serves them
# through the gateway's Traefik). A stack of its own (state key
# speedtest/gateway), so planning it touches nothing else.
#
# Both records are DNS-only (proxied = false) on purpose: a CDN in the path
# would terminate the client's connection at its edge and measure the client
# to the CDN, not to this server.
#
#   (init: see the backend block below)
#   CLOUDFLARE_API_TOKEN=… tofu plan

terraform {
  required_version = ">= 1.10"

  # State on the gateway (infrastructure/tofu-state), client-side encrypted.
  # Moved off S3 2026-11-03; the S3 object is kept, versioned, as the backup
  # until the soak ends. Address and credentials come from the wrapper:
  #
  #   tofu init \
  #     -backend-config=address=https://tofu-state.us-west-1.entropysoftworks.com/v1/speedtest/gateway \
  #     -backend-config=lock_address=https://tofu-state.us-west-1.entropysoftworks.com/v1/speedtest/gateway \
  #     -backend-config=unlock_address=https://tofu-state.us-west-1.entropysoftworks.com/v1/speedtest/gateway \
  #     -backend-config=username=token
  #   TF_HTTP_PASSWORD=$(entropy-vault access-token) TF_VAR_state_passphrase=… tofu plan
  backend "http" {}

  encryption {
    key_provider "pbkdf2" "estate" {
      passphrase = var.state_passphrase
    }
    method "aes_gcm" "estate" {
      keys = key_provider.pbkdf2.estate
    }
    state {
      method = method.aes_gcm.estate
    }
    plan {
      method = method.aes_gcm.estate
    }
  }

  required_providers {
    cloudflare = {
      source  = "cloudflare/cloudflare"
      version = "5.3.0"
    }
  }
}

provider "cloudflare" {}

# The public name: the site's edge, a DNS-only A record to the WAN address
# that infrastructure/traefik keeps current. TCP 443 there is forwarded to
# Traefik's websecure entry point.
resource "cloudflare_dns_record" "public" {
  zone_id = var.ZONE_ID
  name    = var.HOSTNAME
  content = var.ORIGIN_HOSTNAME
  type    = "CNAME"
  proxied = false
  ttl     = 300
  comment = "Managed by OpenTofu (speedtest/deploy/opentofu): DNS-only, a proxy would distort results"
}

# The LAN/tailnet name: straight to Traefik's service address.
resource "cloudflare_dns_record" "internal" {
  zone_id = var.ZONE_ID
  name    = var.INTERNAL_HOSTNAME
  content = var.SERVICE_ADDRESS
  type    = "A"
  proxied = false
  ttl     = 300
  comment = "Managed by OpenTofu (speedtest/deploy/opentofu)"
}

# tofu-state (infrastructure/tofu-state), the estate's OpenTofu state backend
# on the gateway: LAN/tailnet only, same Traefik service address. Kept here
# beside the other us-west-1 service name rather than in a stack whose own
# state would live behind it.
resource "cloudflare_dns_record" "tofu_state_internal" {
  zone_id = var.ZONE_ID
  name    = "tofu-state.us-west-1.entropysoftworks.com"
  content = var.SERVICE_ADDRESS
  type    = "A"
  proxied = false
  ttl     = 300
  comment = "Managed by OpenTofu (speedtest/deploy/opentofu): tofu-state, LAN/tailnet only"
}

output "names" {
  value = [
    cloudflare_dns_record.public.name,
    cloudflare_dns_record.internal.name,
    cloudflare_dns_record.tofu_state_internal.name,
  ]
}
