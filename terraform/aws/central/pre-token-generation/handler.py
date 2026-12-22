"""Cognito Pre Token Generation trigger for the CI token bridge.

The web API's token exchange (``POST /api/v1/auth/exchange``) verifies a CI job's
own OIDC token, decides what the job may do, and requests a client-credentials
token from the user pool with the bridge's confidential app client. It passes the
decision as ``aws_client_metadata``; on ``TokenGeneration_ClientCredentials``
(trigger event version 3) this handler copies a fixed set of keys from it into
the access token. See ``_handle_client_credentials``.

This path fails closed: a bad request from the bridge raises, which refuses the
token. There is no user and no live session to drop.

User sign-ins and refreshes: Cognito puts readable custom attributes in the ID
token but never in the access token, which clients send once it carries ``iw/``
scopes. With a V2/V3 event the handler copies the user's stored project
attribute (``CLAIM_NAME``) into the access token, so both tokens carry the same
projects. It adds nothing else, and never raises on this path: raising would
fail the sign-in or drop a live session.
"""

import json
import logging
import os
from typing import Any, Dict

logger = logging.getLogger()
logger.setLevel(logging.INFO)

# Project claim the bridge may set on CI tokens, as on user tokens.
CLAIM_NAME = os.environ.get("CLAIM_NAME", "custom:allowed_projects")

# The token bridge's confidential app client. Only client-credentials requests from
# this client get custom claims; empty disables the M2M path entirely.
M2M_BRIDGE_CLIENT_ID = os.environ.get("M2M_BRIDGE_CLIENT_ID", "")
# aws_client_metadata key the bridge puts its JSON-encoded claims object under.
# Client metadata values are strings, so the claims travel as one JSON document.
M2M_CLAIMS_METADATA_KEY = "infraweave_claims"
# The only claims the bridge may set. Anything else in the metadata is dropped, so
# a bug in the bridge's policy cannot stamp arbitrary claims into a token. Adding a
# claim means adding it here (and to the API that reads it).
M2M_CLAIM_KEYS = frozenset(
    {
        "infraweave:principal",
        "infraweave:grants",
        "infraweave:ref",
        "infraweave:workflow_ref",
        CLAIM_NAME,
    }
)


def _is_claim_value(value: Any) -> bool:
    """Types V2/V3 accept as claim values: string, number, boolean, string array, object."""
    if isinstance(value, bool) or isinstance(value, (str, int, float)):
        return True
    if isinstance(value, list):
        return all(isinstance(item, str) for item in value)
    return isinstance(value, dict)


def _handle_client_credentials(event: Dict[str, Any]) -> Dict[str, Any]:
    """Copy the bridge's pre-decided claims into an M2M access token.

    Trust rests on two checks: the request came from the bridge's client (whose
    secret only the bridge holds), and only ``M2M_CLAIM_KEYS`` are copied. This
    handler makes no access decision of its own.
    """
    client_id = (event.get("callerContext") or {}).get("clientId")
    if not M2M_BRIDGE_CLIENT_ID or client_id != M2M_BRIDGE_CLIENT_ID:
        # Some other M2M client: issue the token untouched. It carries no
        # infraweave claims, so the API's policy has nothing to grant it.
        logger.warning("Client credentials request from non-bridge client %r; no claims added", client_id)
        return event

    metadata = (event.get("request") or {}).get("clientMetadata") or {}
    raw = metadata.get(M2M_CLAIMS_METADATA_KEY)
    if not isinstance(raw, str) or not raw:
        raise ValueError(f"Bridge request is missing the {M2M_CLAIMS_METADATA_KEY} client metadata")
    try:
        requested = json.loads(raw)
    except ValueError as error:
        raise ValueError(f"{M2M_CLAIMS_METADATA_KEY} is not valid JSON") from error
    if not isinstance(requested, dict):
        raise ValueError(f"{M2M_CLAIMS_METADATA_KEY} must be a JSON object")

    dropped = sorted(set(requested) - M2M_CLAIM_KEYS)
    if dropped:
        logger.warning("Dropping claims the bridge may not set: %s", dropped)
    claims = {key: value for key, value in requested.items() if key in M2M_CLAIM_KEYS}

    invalid = sorted(key for key, value in claims.items() if not _is_claim_value(value))
    if invalid:
        raise ValueError(f"Unsupported claim value type for: {invalid}")
    if not isinstance(claims.get("infraweave:principal"), str) or not claims["infraweave:principal"]:
        # Without a principal the token would be anonymous to the API.
        raise ValueError("Bridge claims must include a non-empty infraweave:principal")

    response = event.setdefault("response", {})
    details = response.get("claimsAndScopeOverrideDetails") or {}
    response["claimsAndScopeOverrideDetails"] = details
    details["accessTokenGeneration"] = {"claimsToAddOrOverride": claims}
    logger.info("Issued M2M claims for %s", claims["infraweave:principal"])
    return event


def _handle_user(event: Dict[str, Any]) -> Dict[str, Any]:
    """Copy the user's stored project attribute into the access token (V2/V3 only)."""
    if str(event.get("version", "1")) not in ("2", "3"):
        # V1 can only change the ID token, which already carries the attribute.
        return event
    attributes = (event.get("request") or {}).get("userAttributes") or {}
    value = attributes.get(CLAIM_NAME)
    if not isinstance(value, str) or not value:
        return event
    response = event.setdefault("response", {})
    details = response.get("claimsAndScopeOverrideDetails") or {}
    response["claimsAndScopeOverrideDetails"] = details
    details["accessTokenGeneration"] = {"claimsToAddOrOverride": {CLAIM_NAME: value}}
    return event


def lambda_handler(event: Dict[str, Any], context: Any = None) -> Dict[str, Any]:
    if event.get("triggerSource") == "TokenGeneration_ClientCredentials":
        # Refusing the token is the correct outcome for a malformed bridge request.
        return _handle_client_credentials(event)
    try:
        return _handle_user(event)
    except Exception:  # noqa: BLE001 - a raise here would fail the sign-in
        logger.error("Could not copy %s into the access token", CLAIM_NAME, exc_info=True)
        return event
