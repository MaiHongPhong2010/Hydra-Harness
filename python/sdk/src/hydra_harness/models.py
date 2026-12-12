from __future__ import annotations

from dataclasses import dataclass
from typing import Literal, TypeAlias

from pydantic import BaseModel, Field, JsonValue as PydanticJsonValue, StrictInt, StrictStr, model_validator

JsonScalar: TypeAlias = str | int | float | bool | None
JsonValue: TypeAlias = JsonScalar | dict[str, "JsonValue"] | list["JsonValue"]
JsonObject: TypeAlias = dict[str, JsonValue]


@dataclass(slots=True)
class Notification:
    method: str
    payload: JsonObject


@dataclass(slots=True)
class IncomingRequest:
    id: str | int
    method: str
    payload: JsonObject


class ServerInfo(BaseModel):
    name: str | None = None
    version: str | None = None


class InitializeResponse(BaseModel):
    serverInfo: ServerInfo | None = None
    capabilities: dict[str, object] | None = None


class CommandResult(BaseModel):
    """Acknowledged command result, also recorded by its command/done event."""

    kind: StrictStr = Field(min_length=1)
    text: StrictStr | None = None
    sourceEventSeq: StrictInt | None = Field(default=None, ge=0)


class CommandExecution(BaseModel):
    """Runtime command identity and its durable execution result."""

    commandId: StrictStr = Field(min_length=1)
    result: CommandResult


class SessionQueryResponse(BaseModel):
    """A query accepted as either an ordinary prompt or a command."""

    kind: Literal["prompt", "command"]
    messageId: StrictStr | None = Field(default=None, min_length=1)
    execution: CommandExecution | None = None

    @model_validator(mode="after")
    def _require_matching_result(self) -> "SessionQueryResponse":
        if self.kind == "prompt":
            if self.messageId is None or self.execution is not None:
                raise ValueError("prompt query requires only messageId")
        elif self.execution is None or self.messageId is not None:
            raise ValueError("command query requires only execution")
        return self


class UserQuestionRequest(BaseModel):
    """Runtime question batch preserving options, details and presentation intent."""

    request_id: StrictStr = Field(alias="requestId", min_length=1)
    session_id: StrictStr = Field(alias="sessionId", min_length=1)
    questions: list[dict[str, PydanticJsonValue]] = Field(min_length=1)

    @model_validator(mode="after")
    def _require_question_text(self) -> "UserQuestionRequest":
        if any(not isinstance(item.get("id"), str) or not isinstance(item.get("question"), str)
               for item in self.questions):
            raise ValueError("questions require id and question strings")
        return self


class UserQuestionAnswerItem(BaseModel):
    """Answer to an original question ID, with selected labels or custom text."""

    id: StrictStr
    selected: list[StrictStr]
    custom: StrictStr | None = None


class UserQuestionAnswer(BaseModel):
    """Answers to the runtime's original questions; empty answers grant nothing."""

    answers: list[UserQuestionAnswerItem]
