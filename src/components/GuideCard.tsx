import type { Classification, Guide, RunnabilityClass } from "../types";
import "./GuideCard.css";

export interface GuideCardProps {
  classification: Classification;
  guide: Guide;
}

const INDICATOR_LABEL: Record<RunnabilityClass, string> = {
  Green: "Green",
  Yellow: "Yellow",
  DockerGate: "Docker Required",
  Red: "Red",
};

const INDICATOR_CLASS: Record<RunnabilityClass, string> = {
  Green: "guide-card-indicator--green",
  Yellow: "guide-card-indicator--yellow",
  DockerGate: "guide-card-indicator--dockergate",
  Red: "guide-card-indicator--red",
};

export function GuideCard(props: GuideCardProps) {
  const { classification, guide } = props;

  return (
    <div className="guide-card">
      <span
        className={`guide-card-indicator ${INDICATOR_CLASS[classification.class]}`}
      >
        <span className="guide-card-dot" />
        {INDICATOR_LABEL[classification.class]}
      </span>
      <h2 className="guide-card-title">{guide.title}</h2>
      <p className="guide-card-summary">{guide.summary}</p>
      <ol className="guide-card-steps">
        {guide.steps.map((step, index) => (
          <li key={index}>{step}</li>
        ))}
      </ol>
    </div>
  );
}
