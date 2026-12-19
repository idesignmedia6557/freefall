"""Z.AI (GLM) Chat Completions (OpenAI format), streamed.

Spec `zai:<model>`, e.g. `zai:glm-4.6v`: the GLM-V models read screenshots.
Key: ZAI_API_KEY. The international endpoint is https://api.z.ai/api/paas/v4
(config `[base_urls] zai` points elsewhere, such as open.bigmodel.cn).
GLM-V models point on a 0-1000 grid (commands.model_space)."""

from __future__ import annotations

from typing import Sequence

from .base import Frame, Message, ProviderError
from .openai_compatible import OpenAICompatibleProvider


class ZaiProvider(OpenAICompatibleProvider):
    vendor = "zai"

    def headers(self) -> dict[str, str]:
        if not self._key:
            raise ProviderError("no Z.AI API key (set ZAI_API_KEY)")
        return super().headers()

    def payload(self, messages: list[Message], images: Sequence[Frame], max_tokens: int) -> dict:
        p = super().payload(messages, images, max_tokens)
        # GLM thinks first by default: that delays the first command and can
        # use up max_tokens before one is written.
        p["thinking"] = {"type": "disabled"}
        return p


def create(model: str, config) -> ZaiProvider:
    return ZaiProvider(model, config.api_key("zai"), config.base_url("zai"))
