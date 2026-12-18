package infraweave.publish

import rego.v1

# Publishes with M2M access tokens issued by `/api/v1/auth/exchange`.
#
# Those tokens come from the platform Cognito pool (client credentials on the
# bridge client), so they route to the `raw` provider. Every repository gets
# the same `sub`/`client_id`; what tells them apart are the claims the
# exchange policy put in the token:
#
#   infraweave:principal  e.g. "github:example-org/tf-module-aa"
#   infraweave:grants     {"module": ["module_aa"], "stack": ["stack_aa"]}
#   infraweave:ref        e.g. "refs/heads/main"
#
# A publish is allowed when the requested resource name is listed under its
# resource type in `infraweave:grants`. Tokens from the trusted ref may target
# release tracks; any other ref may target only `dev`. `provider` and `policy`
# are exempt from track gating (as in github_oidc.rego), but still need a
# grant entry for their resource type.
#
# Expected input shape:
#
# {
#   "identity": {
#     "provider": "raw",
#     "issuer": "https://cognito-idp.us-west-2.amazonaws.com/us-west-2_example",
#     "subject": "examplebridgeclientid0000",
#     "claims": {
#       "iss": "https://cognito-idp.us-west-2.amazonaws.com/us-west-2_example",
#       "client_id": "examplebridgeclientid0000",
#       "token_use": "access",
#       "infraweave:principal": "github:example-org/tf-module-aa",
#       "infraweave:grants": {"module": ["module_aa"], "stack": ["stack_aa"]},
#       "infraweave:ref": "refs/heads/main"
#     }
#   },
#   "request": {
#     "action": "publish",
#     "resource_type": "module",
#     "resource_name": "module_aa",
#     "track": "stable"
#   }
# }

default allow := false

# Replace with your Cognito user pool issuer and the bridge app client id.
cognito_issuer := "https://cognito-idp.us-west-2.amazonaws.com/us-west-2_example"

bridge_client_id := "examplebridgeclientid0000"

trusted_ref := "refs/heads/main"

trusted_tracks := {"stable", "rc", "beta", "alpha"}

untrusted_tracks := {"dev"}

track_exempt_types := {"provider", "policy"}

allow if {
	input.identity.provider == "raw"
	input.identity.issuer == cognito_issuer
	input.identity.claims.client_id == bridge_client_id
	input.identity.claims.token_use == "access"
	resource_granted
	track_allowed
}

# Grants are normally an object claim. Accept a JSON-encoded string too, in
# case a gateway hands complex claims through as strings.
grants := g if {
	g := input.identity.claims["infraweave:grants"]
	is_object(g)
}

grants := json.unmarshal(g) if {
	g := input.identity.claims["infraweave:grants"]
	is_string(g)
	json.is_valid(g)
}

resource_granted if {
	names := grants[input.request.resource_type]
	names[_] == input.request.resource_name
}

track_allowed if {
	track_exempt_types[input.request.resource_type]
}

track_allowed if {
	track := object.get(input.request, "track", "")
	track != ""
	allowed_tracks[track]
}

allowed_tracks := trusted_tracks if {
	object.get(input.identity.claims, "infraweave:ref", "") == trusted_ref
}

allowed_tracks := untrusted_tracks if {
	object.get(input.identity.claims, "infraweave:ref", "") != trusted_ref
}
