variable "ZONE_ID" {
  description = "Cloudflare zone ID for entropysoftworks.com."
  type        = string
  default     = "262b354761620e3e73f8209e68587891"
}

variable "HOSTNAME" {
  description = "The public name."
  type        = string
  default     = "speedtest.entropysoftworks.com"
}

variable "ORIGIN_HOSTNAME" {
  description = "The site's edge: a DNS-only A record to the WAN address (infrastructure/traefik)."
  type        = string
  default     = "edge.us-west-1.entropysoftworks.com"
}

variable "INTERNAL_HOSTNAME" {
  description = "The LAN/tailnet name."
  type        = string
  default     = "speedtest.us-west-1.entropysoftworks.com"
}

variable "SERVICE_ADDRESS" {
  description = "Traefik's service address on the gateway (infrastructure/traefik traefik_service_address)."
  type        = string
  default     = "10.200.20.2"
}

variable "state_passphrase" {
  description = "OpenTofu state-encryption passphrase (Vault tier0 tofu/state-passphrase:production). Never in a file in the repo."
  type        = string
  sensitive   = true
}
