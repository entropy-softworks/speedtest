# The speed test's names (deploy/ansible/roles/speedtest_gateway serves them
# through the gateway's Traefik). A stack of its own (state key
# speedtest/gateway.tfstate), so planning it touches nothing else.
#
# Both records are DNS-only (proxied = false) on purpose: a CDN in the path
# would terminate the client's connection at its edge and measure the client
# to the CDN, not to this server.
#
#   tofu init -backend-config=bucket=opentofu-600881993343-us-east-2-an \
#     -backend-config=key=speedtest/gateway.tfstate \
#     -backend-config=region=us-east-2 -backend-config=use_lockfile=true
#   CLOUDFLARE_API_TOKEN=… tofu plan

terraform {
  required_version = ">= 1.10"

  backend "s3" {}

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

output "names" {
  value = [cloudflare_dns_record.public.name, cloudflare_dns_record.internal.name]
}
