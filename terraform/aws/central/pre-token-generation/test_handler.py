"""Unit tests for the Pre Token Generation trigger.

Run with the standard library only — no pytest, nothing to install:

    python3 -m unittest discover -s pre-token-generation
"""

import json
import os
import sys
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import handler  # noqa: E402

CLAIM = "custom:allowed_projects"


BRIDGE = "bridge-client-id"
PRINCIPAL = "github:example-org/repo-a"


def make_m2m_event(claims=None, client_id=BRIDGE, raw_metadata=None):
    if raw_metadata is None:
        raw_metadata = (
            {handler.M2M_CLAIMS_METADATA_KEY: json.dumps(claims)} if claims is not None else {}
        )
    return {
        "version": "3",
        "triggerSource": "TokenGeneration_ClientCredentials",
        "userPoolId": "us-west-2_abc123",
        "callerContext": {"clientId": client_id},
        "request": {"scopes": ["iw/module:publish"], "clientMetadata": raw_metadata},
        "response": {},
    }


def access_claims_of(result):
    details = result["response"]["claimsAndScopeOverrideDetails"]
    return details["accessTokenGeneration"]["claimsToAddOrOverride"]


class ClientCredentialsTests(unittest.TestCase):
    def setUp(self):
        for name, value in (("M2M_BRIDGE_CLIENT_ID", BRIDGE), ("logger", mock.MagicMock())):
            patcher = mock.patch.object(handler, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def test_copies_the_bridge_claims_into_the_access_token(self):
        claims = {
            "infraweave:principal": PRINCIPAL,
            "infraweave:grants": {"module": ["module_aa"], "stack": ["stack_aa"]},
            "infraweave:ref": "refs/heads/main",
            CLAIM: "111122223333,444455556666",
        }

        result = handler.lambda_handler(make_m2m_event(claims))

        self.assertEqual(access_claims_of(result), claims)
        self.assertNotIn("idTokenGeneration", result["response"]["claimsAndScopeOverrideDetails"])

    def test_drops_claims_not_on_the_allowlist(self):
        result = handler.lambda_handler(
            make_m2m_event(
                {
                    "infraweave:principal": PRINCIPAL,
                    "email": "admin@corp.com",
                    "cognito:groups": ["admins"],
                    "infraweave:admin": True,
                }
            )
        )

        self.assertEqual(access_claims_of(result), {"infraweave:principal": PRINCIPAL})

    def test_other_clients_get_no_claims(self):
        event = make_m2m_event({"infraweave:principal": PRINCIPAL}, client_id="someone-else")

        result = handler.lambda_handler(event)

        self.assertEqual(result["response"], {})

    def test_disabled_when_no_bridge_client_is_configured(self):
        with mock.patch.object(handler, "M2M_BRIDGE_CLIENT_ID", ""):
            result = handler.lambda_handler(make_m2m_event({"infraweave:principal": PRINCIPAL}))

        self.assertEqual(result["response"], {})

    def test_refuses_a_bridge_request_without_metadata(self):
        # Fail closed: raising refuses the token, which is right for a bad bridge call.
        with self.assertRaises(ValueError):
            handler.lambda_handler(make_m2m_event(raw_metadata={}))

    def test_refuses_metadata_that_is_not_json(self):
        with self.assertRaises(ValueError):
            handler.lambda_handler(
                make_m2m_event(raw_metadata={handler.M2M_CLAIMS_METADATA_KEY: "{not json"})
            )

    def test_refuses_metadata_that_is_not_an_object(self):
        with self.assertRaises(ValueError):
            handler.lambda_handler(
                make_m2m_event(raw_metadata={handler.M2M_CLAIMS_METADATA_KEY: json.dumps(["x"])})
            )

    def test_refuses_claims_without_a_principal(self):
        for claims in ({}, {"infraweave:principal": ""}, {"infraweave:principal": 42}):
            with self.subTest(claims=claims), self.assertRaises(ValueError):
                handler.lambda_handler(make_m2m_event(claims))

    def test_refuses_unsupported_claim_value_types(self):
        claims = {"infraweave:principal": PRINCIPAL, "infraweave:ref": [1, 2]}

        with self.assertRaises(ValueError):
            handler.lambda_handler(make_m2m_event(claims))


def make_user_event(version="2", source="TokenGeneration_HostedAuth", attributes=None):
    return {
        "version": version,
        "triggerSource": source,
        "userPoolId": "us-west-2_abc123",
        "userName": "user@example.com",
        "request": {"userAttributes": attributes if attributes is not None else {"email": "user@example.com"}},
        "response": {},
    }


class UserTokenTests(unittest.TestCase):
    def test_copies_the_project_attribute_into_the_access_token(self):
        for version in ("2", "3"):
            for source in ("TokenGeneration_HostedAuth", "TokenGeneration_RefreshTokens"):
                event = make_user_event(version, source, {"email": "user@example.com", CLAIM: "111122223333"})
                with self.subTest(version=version, source=source):
                    result = handler.lambda_handler(event)
                    self.assertEqual(access_claims_of(result), {CLAIM: "111122223333"})
                    self.assertNotIn("idTokenGeneration", result["response"]["claimsAndScopeOverrideDetails"])

    def test_leaves_v1_events_alone(self):
        event = make_user_event("1", attributes={CLAIM: "111122223333"})
        self.assertEqual(handler.lambda_handler(event)["response"], {})

    def test_adds_nothing_without_the_attribute(self):
        for attributes in ({"email": "user@example.com"}, {CLAIM: ""}, {}):
            with self.subTest(attributes=attributes):
                self.assertEqual(handler.lambda_handler(make_user_event(attributes=attributes))["response"], {})

    def test_never_raises_on_a_user_event(self):
        event = make_user_event(attributes={CLAIM: "111122223333"})
        event["response"] = None  # malformed
        with mock.patch.object(handler, "logger"):
            self.assertIs(handler.lambda_handler(event), event)


if __name__ == "__main__":
    unittest.main()
