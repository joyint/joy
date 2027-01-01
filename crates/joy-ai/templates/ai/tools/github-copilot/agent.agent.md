---
name: {{ agent.name }}
description: {{ agent.description }}
---
<!-- joy:managed -->

{{ agent.description }}
{% for c in agent.constraints %}
- {{ c }}
{% endfor %}
